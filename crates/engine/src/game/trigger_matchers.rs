use crate::game::object_reads::Reader;
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;

use crate::game::game_object::LinkedAbilitySource;
use crate::types::ability::{
    rewrite_filter_props, AbilityTag, BlockerCountThreshold, ControllerRef, DamageKindFilter,
    DestinationConstraint, EffectKind, EventOccurrence, FilterProp, ManaAbilityProducedFilter,
    OriginConstraint, PlayOriginQualifier, TargetFilter, TargetRef, TriggerDefinition, TypedFilter,
};
use crate::types::events::{
    flip_result, BoundActivationCost, ExertOrigin, GameEvent, LifeChangePosition, PlayerActionKind,
    TriggeredAbilityOrigin,
};
use crate::types::game_state::{DamageRecord, GameState, TriggerSourceContext};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::player::PlayerId;
use crate::types::statics::TriggerCause;
use crate::types::triggers::{
    AbilityLifecyclePoint, CausedAbilitySource, ControlChangeSide, ExploredCard, PlaneswalkRole,
    TriggerMode,
};
use crate::types::zones::Zone;

use super::triggers::TriggerMatcher;

pub fn trigger_matcher(mode: TriggerMode) -> Option<TriggerMatcher> {
    trigger_route(&mode).map(|route| route.matcher)
}

/// What a mode's matcher does with the event of the trigger's own object leaving the battlefield.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OnDeparture {
    /// The matcher reads no event a departure produces.
    Silent,
    /// The zone-change matcher, or one delegating to it: silent only in the entry shape.
    SilentAsEntry,
    /// The matcher can match the object's own departure.
    Fires,
}

/// A mode's matcher, with its departure class decided on the same arm.
struct TriggerRoute {
    matcher: TriggerMatcher,
    on_departure: OnDeparture,
}

fn silent(matcher: TriggerMatcher) -> TriggerRoute {
    TriggerRoute {
        matcher,
        on_departure: OnDeparture::Silent,
    }
}

fn silent_as_entry(matcher: TriggerMatcher) -> TriggerRoute {
    TriggerRoute {
        matcher,
        on_departure: OnDeparture::SilentAsEntry,
    }
}

fn fires(matcher: TriggerMatcher) -> TriggerRoute {
    TriggerRoute {
        matcher,
        on_departure: OnDeparture::Fires,
    }
}

/// CR 603.6a: a zone-change trigger in this shape observes only a move onto the battlefield.
pub(crate) fn trigger_is_an_entry(def: &TriggerDefinition) -> bool {
    def.destination == Some(Zone::Battlefield)
        && def.zone_change_clauses.is_empty()
        && def.origin_zones.is_empty()
}

/// CR 603.2 + CR 603.6a + CR 603.6c + CR 603.10a: whether `def` can trigger on its own object
/// leaving the battlefield. A mode with no route — a state trigger (CR 603.8) or an unknown
/// mode — is assumed to.
pub(crate) fn trigger_can_fire_as_its_object_leaves(def: &TriggerDefinition) -> bool {
    trigger_route(&def.mode).is_none_or(|route| match route.on_departure {
        OnDeparture::Silent => false,
        OnDeparture::SilentAsEntry => !trigger_is_an_entry(def),
        OnDeparture::Fires => true,
    })
}

fn trigger_route(mode: &TriggerMode) -> Option<TriggerRoute> {
    Some(match mode {
        // CR 702.100a: Evolve — fires when a creature the trigger controller
        // controls enters the battlefield. build_evolve_trigger sets
        // .destination(Battlefield); valid_card filtering and the power/toughness
        // intervening-if (CR 603.4) are handled downstream by
        // zone_change_clause_matches / check_trigger_condition respectively.
        TriggerMode::ChangesZone | TriggerMode::Evolve => silent_as_entry(match_changes_zone),
        TriggerMode::Evolved => silent(match_evolved),
        TriggerMode::GotchaSaid => silent(match_gotcha_said),
        TriggerMode::Touched => silent(match_touched),
        TriggerMode::ChangesZoneAll => silent_as_entry(match_changes_zone_all),
        // CR 702.55c: Haunt payoff — fires from exile when the haunted creature
        // dies; resolved through the `ExileLinkKind::Haunt` link.
        TriggerMode::HauntedCreatureDies => fires(crate::game::haunt::match_haunted_creature_dies),
        TriggerMode::DamageDone
        | TriggerMode::DamageDoneOnce
        | TriggerMode::DamageAll
        | TriggerMode::DamageDealtOnce => silent(match_damage_done),
        TriggerMode::DamageDoneOnceByController => silent(match_damage_done_once_by_controller),
        TriggerMode::SpellCast | TriggerMode::SpellCastOrCopy | TriggerMode::SpellCopy => {
            silent(match_spell_cast)
        }
        TriggerMode::Attacks => silent(match_attacks),
        // CR 701.43d: linked "when you do" trigger fires when the source creature
        // is exerted as it attacks.
        TriggerMode::Exerted => silent(match_exerted),
        // CR 607.2h + CR 702.154b: linked Enlist trigger fires when the
        // source creature enlisted another creature as it attacked.
        TriggerMode::Enlisted => silent(match_enlisted),
        TriggerMode::Discover => silent(match_discover),
        TriggerMode::Adapt => silent(match_adapt),
        TriggerMode::Connives => silent(match_connives),
        TriggerMode::Foretell => silent(match_foretell),
        // CR 615.13: standalone damage-prevention trigger. Kept in lockstep with
        // the `r.insert` in `build_trigger_registry` — `damage_prevented_once_registry_and_match_arm_agree`
        // is the guard.
        TriggerMode::DamagePreventedOnce => silent(match_damage_prevented),
        TriggerMode::AttackersDeclared | TriggerMode::AttackersDeclaredOneTarget => {
            silent(match_attackers_declared)
        }
        TriggerMode::Blocks => silent(match_blocks),
        TriggerMode::BlockersDeclared => silent(match_blockers_declared),
        // CR 603.10e: countering reads a spell, never a permanent's departure.
        TriggerMode::Countered => silent(match_countered),
        TriggerMode::CounterAdded
        | TriggerMode::CounterAddedOnce
        | TriggerMode::CounterAddedAll => silent(match_counter_added),
        // CR 122.2: counters on a departing object cease to exist without being removed.
        TriggerMode::CounterRemoved | TriggerMode::CounterRemovedOnce => {
            silent(match_counter_removed)
        }
        TriggerMode::Taps | TriggerMode::TapAll => silent(match_taps),
        TriggerMode::Untaps | TriggerMode::UntapAll => silent(match_untaps),
        TriggerMode::LifeGained => silent(match_life_gained),
        TriggerMode::LifeLost | TriggerMode::LifeLostAll => silent(match_life_lost),
        TriggerMode::LifeChanged => silent(match_life_changed),
        TriggerMode::Drawn => silent(match_drawn),
        TriggerMode::Discarded | TriggerMode::DiscardedAll => silent(match_discarded),
        // CR 701.21a + CR 603.10a: a sacrifice moves the permanent off the battlefield.
        TriggerMode::Sacrificed | TriggerMode::SacrificedOnce => fires(match_sacrificed),
        // CR 701.8a: destroying moves the permanent off the battlefield.
        TriggerMode::Destroyed => fires(match_destroyed),
        TriggerMode::TokenCreated | TriggerMode::TokenCreatedOnce => silent(match_token_created),
        TriggerMode::TurnBegin => silent(match_turn_begin),
        TriggerMode::Phase | TriggerMode::PayEcho | TriggerMode::PayCumulativeUpkeep => {
            silent(match_phase)
        }
        TriggerMode::BecomesTarget | TriggerMode::BecomesTargetOnce => silent(match_becomes_target),
        TriggerMode::LandPlayed => silent(match_land_played),
        TriggerMode::PlayCard => silent(match_play_card_without_reader),
        TriggerMode::ManaAdded => silent(match_mana_added),
        TriggerMode::ManaAbilityProduced => silent(match_mana_ability_produced),
        TriggerMode::SearchedLibrary
        | TriggerMode::Scry
        | TriggerMode::Surveil
        | TriggerMode::CollectEvidence
        | TriggerMode::Investigated => silent(match_player_action),
        // CR 701.61a: the joined action list includes forage, which can sacrifice a Food.
        TriggerMode::PlayerPerformedAction => fires(match_player_action),
        // CR 603.6c: a leaves-the-battlefield trigger.
        TriggerMode::LeavesBattlefield => fires(match_leaves_battlefield),
        TriggerMode::BecomesBlocked => silent(match_becomes_blocked),
        TriggerMode::YouAttack => silent(match_you_attack),
        TriggerMode::YouAttackUnblocked => silent(match_you_attack_unblocked),
        TriggerMode::DamageReceived => silent(match_damage_received),
        TriggerMode::ExcessDamage => silent(match_excess_damage),
        TriggerMode::ExcessDamageAll => silent(match_excess_damage_all),
        TriggerMode::AttackerBlocked
        | TriggerMode::AttackerBlockedOnce
        | TriggerMode::AttackerBlockedByCreature => silent(match_attacker_blocked),
        TriggerMode::AttackerUnblocked | TriggerMode::AttackerUnblockedOnce => {
            silent(match_attacker_unblocked)
        }
        TriggerMode::Milled | TriggerMode::MilledOnce | TriggerMode::MilledAll => {
            silent(match_milled)
        }
        // CR 701.13a + CR 603.6c: exiling a permanent moves it off the battlefield.
        TriggerMode::Exiled => fires(match_exiled),
        TriggerMode::Attached => silent(match_attached),
        // CR 701.3d + CR 603.10c: an attachment leaving the battlefield becomes unattached.
        TriggerMode::Unattach => fires(match_unattach),
        TriggerMode::Cycled => silent(match_cycled),
        TriggerMode::CycledOrDiscarded => silent(match_cycled_or_discarded),
        TriggerMode::Shuffled => silent(match_shuffled),
        TriggerMode::Revealed => silent(match_revealed),
        TriggerMode::TapsForMana => silent(match_taps_for_mana),
        // CR 603.10d: a control-loss trigger looks back in time, so the mode (both sides) is
        // classed with departures.
        TriggerMode::ChangesController { .. } => fires(match_changes_controller),
        TriggerMode::Transformed => silent(match_transformed),
        TriggerMode::Fight | TriggerMode::FightOnce => silent(match_fight),
        // Matches every event, a departure's included.
        TriggerMode::Immediate | TriggerMode::Always => fires(match_always),
        TriggerMode::Explored { .. } => silent(match_explored),
        TriggerMode::TurnFaceUp => silent(match_turn_face_up),
        TriggerMode::ManifestDread => silent(match_manifest_dread),
        TriggerMode::DayTimeChanges => silent(match_day_time_changes),
        TriggerMode::CommitCrime => silent(match_commit_crime),
        TriggerMode::CaseSolved => silent(match_case_solved),
        TriggerMode::ClassLevelGained => silent(match_class_level_gained),
        TriggerMode::BecomeMonarch => silent(match_become_monarch),
        TriggerMode::RolledDie | TriggerMode::RolledDieOnce => silent(match_rolled_die),
        TriggerMode::FlippedCoin => silent(match_flipped_coin),
        TriggerMode::Clashed => silent(match_clash),
        TriggerMode::Vote => silent(match_vote_resolved),
        TriggerMode::RingTemptsYou => silent(match_ring_tempts_you),
        TriggerMode::DungeonCompleted => silent(match_dungeon_completed),
        // CR 311.7 / CR 901.9b: "Whenever chaos ensues" fires for the active plane.
        TriggerMode::ChaosEnsues => silent(match_chaos_ensues),
        // CR 701.31 / CR 701.31d / CR 901.11: all planeswalk triggers route to one
        // matcher that reads the `PlaneswalkRole` off the trigger's mode — `From`
        // and `To` bind the source to that endpoint, `Any` is source-independent.
        TriggerMode::Planeswalked { .. } => silent(match_planeswalked),
        // CR 715.2e: "whenever the final chapter ability of a Saga you control
        // triggers/resolves" — one matcher reads the lifecycle axis off the
        // mode.
        TriggerMode::FinalSagaChapterAbility { .. } => silent(match_saga_chapter_ability),
        // CR 904.9 / CR 701.32b: "When you set this scheme in motion" fires for
        // the scheme set in motion.
        TriggerMode::SetInMotion => silent(match_set_in_motion),
        // CR 701.33b: "When you abandon this scheme" fires for the abandoned scheme.
        TriggerMode::Abandoned => silent(match_abandoned),
        TriggerMode::RoomEntered => silent(match_room_entered),
        TriggerMode::UnlockDoor => silent(match_unlock_door),
        TriggerMode::FullyUnlock => silent(match_fully_unlock),
        TriggerMode::TakesInitiative => silent(match_takes_initiative),
        // CR 702.110a + CR 702.110b: the exploiting creature may sacrifice itself.
        TriggerMode::Exploited => fires(match_exploited),
        TriggerMode::BecomeRenowned => silent(match_become_renowned),
        TriggerMode::BecomeMonstrous => silent(match_become_monstrous),
        TriggerMode::ManaExpend => silent(match_mana_expend),
        TriggerMode::EntersOrAttacks => silent_as_entry(match_enters_or_attacks),
        TriggerMode::AttacksOrBlocks => silent(match_attacks_or_blocks),
        TriggerMode::BlocksOrBecomesBlocked => silent(match_blocks_or_becomes_blocked),
        // CR 702.55c: ETB half only on the battlefield; haunted-dies half is synthesized
        // into exile as `HauntedCreatureDies`.
        TriggerMode::EntersOrHauntedCreatureDies => silent_as_entry(match_changes_zone),
        TriggerMode::Crewed | TriggerMode::BecomesCrewed => silent(match_vehicle_crewed),
        TriggerMode::Stationed => silent(match_stationed),
        TriggerMode::Saddled | TriggerMode::BecomesSaddled => silent(match_saddled),
        TriggerMode::Crews => silent(match_crews),
        TriggerMode::Saddles => silent(match_saddles),
        TriggerMode::SaddlesOrCrews => silent(match_saddles_or_crews),
        TriggerMode::NinjutsuActivated => silent(match_ninjutsu_activated),
        TriggerMode::KeywordAbilityActivated(_) => silent(match_keyword_ability_activated),
        TriggerMode::AbilityActivated => silent(match_ability_activated),
        TriggerMode::LoyaltyAbilityActivated => silent(match_loyalty_ability_activated),
        TriggerMode::Firebend => silent(match_firebend),
        // CR 701.65b: airbending exiles.
        TriggerMode::Airbend => fires(match_airbend),
        TriggerMode::Earthbend => silent(match_earthbend),
        TriggerMode::Waterbend => silent(match_waterbend),
        // CR 701.65b: reads the `Airbend` event, and airbending exiles.
        TriggerMode::ElementalBend => fires(match_elemental_bend),
        TriggerMode::BecomesPlotted => silent(match_becomes_plotted),
        // CR 104.3a: "Whenever a player loses the game" — dedicated matcher.
        // CR 800.4a + CR 603.6c: a player leaving the game takes their permanents with them.
        TriggerMode::LosesGame => fires(match_loses_game),
        // CR 702.26c: Phasing triggers fire when a permanent phases in.
        TriggerMode::PhaseIn => silent(match_phase_in),
        // CR 702.26b: Phasing triggers fire when a permanent phases out.
        // CR 702.26d: phasing out is not a zone change.
        TriggerMode::PhaseOut => silent(match_phase_out),
        // CR 107.14: "Whenever you get one or more {E}" — batched player-counter trigger.
        TriggerMode::CounterPlayerAddedAll => silent(match_counter_player_added_all),
        // The matcher reads only `AttractionVisited`; routing one of these modes elsewhere
        // rewrites its arm, and with it its class.
        // CR 603.2 + CR 603.3b: "Whenever [cause] causes a triggered ability
        // [of that creature] to trigger" reads only `AbilityTriggered`, an event
        // no departure produces.
        TriggerMode::AbilityTriggered { .. } => silent(match_ability_triggered),
        TriggerMode::AbilityCast
        | TriggerMode::AbilityResolves
        | TriggerMode::SpellAbilityCast
        | TriggerMode::SpellAbilityCopy
        | TriggerMode::CounterTypeAddedAll
        | TriggerMode::PayLife
        | TriggerMode::PhaseOutAll
        | TriggerMode::NewGame
        | TriggerMode::Championed
        | TriggerMode::PlanarDice
        | TriggerMode::Copied
        | TriggerMode::ConjureAll
        | TriggerMode::ClaimPrize
        | TriggerMode::Devoured
        | TriggerMode::Forage
        | TriggerMode::GiveGift
        | TriggerMode::Mentored
        | TriggerMode::Proliferate
        | TriggerMode::SeekAll
        | TriggerMode::Trains
        | TriggerMode::VisitAttraction => silent(match_visit_attraction),
        TriggerMode::CrankContraption => silent(match_crank_contraption),
        TriggerMode::Specializes => silent(match_specializes),
        // CR 702.140c-d: "Whenever this creature mutates" fires on `Mutated`.
        TriggerMode::Mutates => silent(match_mutates),
        // CR 603.8: State triggers are not event-based — they are checked separately
        // in the priority pipeline, not through the event-matching trigger system.
        TriggerMode::StateCondition => return None,
        // CR 904.9: "as" choices are made by the scheme action (the precombat-main arm,
        // `archenemy::resolve_pending_as_set_in_motion_choices`), never
        // through event matching.
        TriggerMode::AsSetInMotion => return None,
        TriggerMode::Unknown(_) => return None,
    })
}

// ---------------------------------------------------------------------------
// Trigger Registry
// ---------------------------------------------------------------------------

/// Build a registry mapping every TriggerMode to its matcher function.
/// Process-wide cached trigger-matcher registry.
///
/// The registry is a pure constant (`TriggerMode` → fn-pointer) with no
/// per-call state, so it is built exactly once. `unimplemented_mechanics`
/// consults it for every battlefield object on every `apply()`; rebuilding
/// the map per call (619 objects × every action) was the dominant cost in
/// display derivation. Callers on hot paths must use [`trigger_registry`];
/// `build_trigger_registry` remains for the `LazyLock` initializer and tests
/// that need an owned copy.
static TRIGGER_REGISTRY: LazyLock<HashMap<TriggerMode, TriggerMatcher>> =
    LazyLock::new(build_trigger_registry);

/// Cached accessor for the trigger-matcher registry. Built once on first use.
pub fn trigger_registry() -> &'static HashMap<TriggerMode, TriggerMatcher> {
    &TRIGGER_REGISTRY
}

pub fn build_trigger_registry() -> HashMap<TriggerMode, TriggerMatcher> {
    let mut r: HashMap<TriggerMode, TriggerMatcher> = HashMap::new();

    // Core matchers with real logic
    r.insert(TriggerMode::ChangesZone, match_changes_zone);
    r.insert(TriggerMode::ChangesZoneAll, match_changes_zone_all);
    // CR 702.55c: Haunt payoff — fires from exile when the haunted creature dies.
    r.insert(
        TriggerMode::HauntedCreatureDies,
        crate::game::haunt::match_haunted_creature_dies,
    );
    r.insert(TriggerMode::DamageDone, match_damage_done);
    r.insert(TriggerMode::DamageDoneOnce, match_damage_done);
    r.insert(TriggerMode::DamageAll, match_damage_done);
    r.insert(TriggerMode::DamageDealtOnce, match_damage_done);
    r.insert(
        TriggerMode::DamageDoneOnceByController,
        match_damage_done_once_by_controller,
    );
    // CR 615.13: standalone damage-prevention trigger. Graduated out of
    // `unimplemented_modes` below — that array is the insert loop's INPUT, so the
    // removal there MUST be paired with this insert or the mode leaves the
    // registry entirely (which would flip `coverage.rs`'s `mode_supported` to
    // false while runtime dispatch kept working off the match arm).
    r.insert(TriggerMode::DamagePreventedOnce, match_damage_prevented);
    r.insert(TriggerMode::SpellCast, match_spell_cast);
    r.insert(TriggerMode::SpellCastOrCopy, match_spell_cast);
    r.insert(TriggerMode::Attacks, match_attacks);
    r.insert(TriggerMode::Exerted, match_exerted);
    r.insert(TriggerMode::AttackersDeclared, match_attackers_declared);
    r.insert(
        TriggerMode::AttackersDeclaredOneTarget,
        match_attackers_declared,
    );
    r.insert(TriggerMode::Blocks, match_blocks);
    r.insert(TriggerMode::BlockersDeclared, match_blockers_declared);
    r.insert(TriggerMode::Countered, match_countered);
    r.insert(TriggerMode::CounterAdded, match_counter_added);
    r.insert(TriggerMode::CounterAddedOnce, match_counter_added);
    r.insert(TriggerMode::CounterAddedAll, match_counter_added);
    r.insert(TriggerMode::CounterRemoved, match_counter_removed);
    r.insert(TriggerMode::CounterRemovedOnce, match_counter_removed);
    r.insert(TriggerMode::Taps, match_taps);
    r.insert(TriggerMode::TapAll, match_taps);
    r.insert(TriggerMode::Untaps, match_untaps);
    r.insert(TriggerMode::UntapAll, match_untaps);
    r.insert(TriggerMode::LifeGained, match_life_gained);
    r.insert(TriggerMode::LifeLost, match_life_lost);
    r.insert(TriggerMode::LifeLostAll, match_life_lost);
    r.insert(TriggerMode::LifeChanged, match_life_changed);
    r.insert(TriggerMode::Drawn, match_drawn);
    r.insert(TriggerMode::Discarded, match_discarded);
    r.insert(TriggerMode::DiscardedAll, match_discarded);
    r.insert(TriggerMode::Sacrificed, match_sacrificed);
    r.insert(TriggerMode::SacrificedOnce, match_sacrificed);
    r.insert(TriggerMode::Destroyed, match_destroyed);
    r.insert(TriggerMode::TokenCreated, match_token_created);
    r.insert(TriggerMode::TokenCreatedOnce, match_token_created);
    r.insert(TriggerMode::TurnBegin, match_turn_begin);
    r.insert(TriggerMode::Phase, match_phase);
    r.insert(TriggerMode::PayEcho, match_phase);
    // CR 702.24a: Cumulative upkeep — at-upkeep tax trigger; same matcher shape as Echo.
    r.insert(TriggerMode::PayCumulativeUpkeep, match_phase);
    r.insert(TriggerMode::BecomesTarget, match_becomes_target);
    r.insert(TriggerMode::BecomesTargetOnce, match_becomes_target);
    r.insert(TriggerMode::LandPlayed, match_land_played);
    r.insert(TriggerMode::PlayCard, match_play_card_without_reader);
    r.insert(TriggerMode::SpellCopy, match_spell_cast);
    r.insert(TriggerMode::ManaAdded, match_mana_added);
    r.insert(
        TriggerMode::ManaAbilityProduced,
        match_mana_ability_produced,
    );
    r.insert(TriggerMode::SearchedLibrary, match_player_action);
    r.insert(TriggerMode::Scry, match_player_action);
    r.insert(TriggerMode::Surveil, match_player_action);
    r.insert(TriggerMode::CollectEvidence, match_player_action);
    r.insert(TriggerMode::Investigated, match_player_action);
    r.insert(TriggerMode::PlayerPerformedAction, match_player_action);

    // Zone-based: leaves the battlefield
    r.insert(TriggerMode::LeavesBattlefield, match_leaves_battlefield);

    // Combat: becomes blocked, you attack
    r.insert(TriggerMode::BecomesBlocked, match_becomes_blocked);
    r.insert(TriggerMode::YouAttack, match_you_attack);
    r.insert(TriggerMode::YouAttackUnblocked, match_you_attack_unblocked);

    // Damage: is dealt damage
    r.insert(TriggerMode::DamageReceived, match_damage_received);

    // CR 120.10: Excess damage triggers
    r.insert(TriggerMode::ExcessDamage, match_excess_damage);
    r.insert(TriggerMode::ExcessDamageAll, match_excess_damage_all);

    // Promoted trigger matchers -- Standard-relevant combat triggers
    r.insert(TriggerMode::AttackerBlocked, match_attacker_blocked);
    r.insert(TriggerMode::AttackerBlockedOnce, match_attacker_blocked);
    r.insert(
        TriggerMode::AttackerBlockedByCreature,
        match_attacker_blocked,
    );
    r.insert(TriggerMode::AttackerUnblocked, match_attacker_unblocked);
    r.insert(TriggerMode::AttackerUnblockedOnce, match_attacker_unblocked);

    // Promoted trigger matchers -- zone-based triggers
    r.insert(TriggerMode::Milled, match_milled);
    r.insert(TriggerMode::MilledOnce, match_milled);
    r.insert(TriggerMode::MilledAll, match_milled);
    r.insert(TriggerMode::Exiled, match_exiled);

    // Promoted trigger matchers -- attachment triggers
    r.insert(TriggerMode::Attached, match_attached);
    r.insert(TriggerMode::Unattach, match_unattach);

    // Promoted trigger matchers -- other Standard-relevant triggers
    r.insert(TriggerMode::Cycled, match_cycled);
    r.insert(TriggerMode::CycledOrDiscarded, match_cycled_or_discarded);
    r.insert(TriggerMode::Shuffled, match_shuffled);
    r.insert(TriggerMode::Revealed, match_revealed);
    r.insert(TriggerMode::TapsForMana, match_taps_for_mana);
    r.insert(TriggerMode::Transformed, match_transformed);
    r.insert(TriggerMode::Fight, match_fight);
    r.insert(TriggerMode::FightOnce, match_fight);
    r.insert(TriggerMode::Immediate, match_always);
    r.insert(TriggerMode::Always, match_always);
    // CR 701.44a + CR 701.44b: one matcher for every revealed-card qualifier;
    // it reads the qualifier off the trigger's mode. Each qualifier is a
    // distinct registry key (it participates in `TriggerMode`'s Hash/Eq).
    for revealed in [None, Some(ExploredCard::Land), Some(ExploredCard::Nonland)] {
        r.insert(TriggerMode::Explored { revealed }, match_explored);
    }

    // Promoted trigger matchers -- face-down mechanics
    r.insert(TriggerMode::TurnFaceUp, match_turn_face_up);
    // CR 701.62: Manifest Dread actor-side trigger.
    r.insert(TriggerMode::ManifestDread, match_manifest_dread);

    // Promoted trigger matchers -- day/night
    r.insert(TriggerMode::DayTimeChanges, match_day_time_changes);

    // Promoted trigger matchers -- crime mechanic (OTJ+)
    r.insert(TriggerMode::CommitCrime, match_commit_crime);

    // Promoted trigger matchers -- Case enchantments (MKM+)
    r.insert(TriggerMode::CaseSolved, match_case_solved);

    // Promoted trigger matchers -- Class enchantments (AFR+)
    r.insert(TriggerMode::ClassLevelGained, match_class_level_gained);

    // CR 726: Monarch triggers
    r.insert(TriggerMode::BecomeMonarch, match_become_monarch);

    // CR 706: Die rolling triggers
    r.insert(TriggerMode::RolledDie, match_rolled_die);
    r.insert(TriggerMode::RolledDieOnce, match_rolled_die);

    // CR 705: Coin flipping triggers
    r.insert(TriggerMode::FlippedCoin, match_flipped_coin);

    // CR 701.30: Clash trigger
    r.insert(TriggerMode::Clashed, match_clash);

    // CR 701.38: Vote trigger
    r.insert(TriggerMode::Vote, match_vote_resolved);

    // CR 701.54: Ring tempts you trigger
    r.insert(TriggerMode::RingTemptsYou, match_ring_tempts_you);

    // CR 701.52a + CR 702.159a: Attraction visit triggers
    r.insert(TriggerMode::VisitAttraction, match_visit_attraction);
    // Unstable Contraptions: "Whenever you crank this Contraption" listens for
    // `GameEvent::ContraptionCranked`.
    r.insert(TriggerMode::CrankContraption, match_crank_contraption);
    r.insert(TriggerMode::Specializes, match_specializes);

    // CR 702.140c-d: "Whenever this creature mutates" fires on `Mutated`.
    r.insert(TriggerMode::Mutates, match_mutates);

    // CR 309 / CR 701.49: Dungeon triggers
    r.insert(TriggerMode::DungeonCompleted, match_dungeon_completed);
    // CR 311.7 / CR 701.31 / CR 901.9b: Planechase triggers
    r.insert(TriggerMode::ChaosEnsues, match_chaos_ensues);
    // CR 701.31 / CR 701.31d / CR 901.11: one matcher for every planeswalk role;
    // it reads the role off the trigger's mode. Each role is a distinct registry
    // key (role participates in `TriggerMode`'s Hash/Eq).
    for role in [
        PlaneswalkRole::From,
        PlaneswalkRole::To,
        PlaneswalkRole::Any,
    ] {
        r.insert(TriggerMode::Planeswalked { role }, match_planeswalked);
    }
    // CR 603.2 + CR 603.3b: one matcher for every observer shape; it reads the
    // cause and source off the trigger's mode. One representative key per
    // printed cause: Firebender Ascension, Aboleth Spawn, Strict Proctor.
    for (cause, source) in [
        (
            TriggerCause::CreatureAttacking,
            CausedAbilitySource::CausingObject,
        ),
        (
            TriggerCause::EntersBattlefield {
                entrant_filter: crate::types::ability::TargetFilter::Typed(
                    crate::types::ability::TypedFilter::permanent(),
                ),
                entrant: crate::types::statics::CausingObject::Any,
            },
            CausedAbilitySource::CausingObject,
        ),
        (
            TriggerCause::EntersBattlefield {
                entrant_filter: crate::types::ability::TargetFilter::Typed(
                    crate::types::ability::TypedFilter::permanent(),
                ),
                entrant: crate::types::statics::CausingObject::Any,
            },
            CausedAbilitySource::Any,
        ),
    ] {
        r.insert(
            TriggerMode::AbilityTriggered { cause, source },
            match_ability_triggered,
        );
    }
    // CR 603.2 + CR 603.10 / CR 603.10d: one matcher for both control-change
    // sides; it reads the side off the trigger's mode. Each side is a distinct
    // registry key (side participates in `TriggerMode`'s Hash/Eq).
    for side in [ControlChangeSide::Loses, ControlChangeSide::Gains] {
        r.insert(
            TriggerMode::ChangesController { side },
            match_changes_controller,
        );
    }
    // CR 715.2e: one matcher for each lifecycle point; it reads the axis off the
    // trigger's mode. Each point is a distinct registry key (it participates in
    // `TriggerMode`'s Hash/Eq).
    for lifecycle in [
        AbilityLifecyclePoint::Triggered,
        AbilityLifecyclePoint::Resolved,
    ] {
        r.insert(
            TriggerMode::FinalSagaChapterAbility { lifecycle },
            match_saga_chapter_ability,
        );
    }
    // CR 904.9 / CR 701.32b / CR 701.33b: Archenemy scheme triggers
    r.insert(TriggerMode::SetInMotion, match_set_in_motion);
    r.insert(TriggerMode::Abandoned, match_abandoned);
    r.insert(TriggerMode::RoomEntered, match_room_entered);
    r.insert(TriggerMode::UnlockDoor, match_unlock_door);
    r.insert(TriggerMode::FullyUnlock, match_fully_unlock);
    r.insert(TriggerMode::BecomesPlotted, match_becomes_plotted);
    // CR 727: Initiative triggers
    r.insert(TriggerMode::TakesInitiative, match_takes_initiative);

    // CR 104.3a: "Whenever a player loses the game" — player-loss trigger.
    r.insert(TriggerMode::LosesGame, match_loses_game);

    // CR 702.110a: Exploit trigger matcher
    r.insert(TriggerMode::Exploited, match_exploited);

    // CR 701.37b: "When ~ becomes monstrous" — self-trigger on Monstrosity resolution.
    r.insert(TriggerMode::BecomeMonstrous, match_become_monstrous);
    // CR 702.112b: "When ~ becomes renowned" — self-trigger on Renown resolution.
    r.insert(TriggerMode::BecomeRenowned, match_become_renowned);

    // CR 700.14: Expend trigger — cumulative mana spent on spells
    r.insert(TriggerMode::ManaExpend, match_mana_expend);

    // Compound: enters or attacks — fires on ETB or attack events
    r.insert(TriggerMode::EntersOrAttacks, match_enters_or_attacks);

    // Compound: attacks or blocks — fires on attack or block events
    r.insert(TriggerMode::AttacksOrBlocks, match_attacks_or_blocks);

    // CR 509.1h + CR 509.3d: blocks or becomes blocked — fires on either the
    // blocker-declaration or the becomes-blocked event.
    r.insert(
        TriggerMode::BlocksOrBecomesBlocked,
        match_blocks_or_becomes_blocked,
    );

    // CR 702.55c: haunt creature ETB half — haunted-dies half is synthesized in exile.
    r.insert(TriggerMode::EntersOrHauntedCreatureDies, match_changes_zone);

    // CR 702.26c: Phasing triggers fire when a permanent phases in.
    r.insert(TriggerMode::PhaseIn, match_phase_in);

    r.insert(TriggerMode::Discover, match_discover);
    r.insert(TriggerMode::Adapt, match_adapt);
    r.insert(TriggerMode::Connives, match_connives);
    r.insert(TriggerMode::Foretell, match_foretell);
    r.insert(TriggerMode::Enlisted, match_enlisted);
    // CR 702.26b: Phasing triggers fire when a permanent phases out.
    r.insert(TriggerMode::PhaseOut, match_phase_out);

    // CR 107.14: "Whenever you get one or more {E}" — batched player-counter trigger.
    r.insert(
        TriggerMode::CounterPlayerAddedAll,
        match_counter_player_added_all,
    );

    // Remaining trigger modes: recognized but not yet matched against events.
    let unimplemented_modes = [
        // TriggerMode::DamagePreventedOnce — moved to real matcher above
        TriggerMode::AbilityCast,
        TriggerMode::AbilityResolves,
        TriggerMode::SpellAbilityCast,
        TriggerMode::SpellAbilityCopy,
        // TriggerMode::CounterPlayerAddedAll — moved to real matcher above
        TriggerMode::CounterTypeAddedAll,
        TriggerMode::PayLife,
        // TriggerMode::PhaseOut — moved to real matcher above
        TriggerMode::PhaseOutAll,
        TriggerMode::NewGame,
        // TriggerMode::TakesInitiative — moved to real matcher above
        // TriggerMode::LosesGame — moved to real matcher above
        TriggerMode::Championed,
        // TriggerMode::Crewed — moved to real matcher below
        // TriggerMode::Saddled — moved to real matcher below
        // TriggerMode::Evolve — moved to real matcher below
        // TriggerMode::Evolved — moved to real matcher below
        // TriggerMode::Enlisted — moved to real matcher below
        // TriggerMode::DungeonCompleted — moved to real matcher above
        // TriggerMode::RoomEntered — moved to real matcher above
        TriggerMode::PlanarDice,
        // TriggerMode::Planeswalked { .. } — moved to real matcher above
        // TriggerMode::ChaosEnsues — moved to real matcher above
        TriggerMode::Copied,
        TriggerMode::ConjureAll,
        // TriggerMode::Abandoned — moved to real matcher above
        TriggerMode::ClaimPrize,
        TriggerMode::Devoured,
        TriggerMode::Forage,
        TriggerMode::GiveGift,
        TriggerMode::Mentored,
        // TriggerMode::Mutates — moved to real matcher below
        TriggerMode::SeekAll,
        // TriggerMode::SetInMotion — moved to real matcher above
        // TriggerMode::Specializes — moved to real matcher above
        // TriggerMode::Stationed — moved to real matcher below
        TriggerMode::Trains,
        // TriggerMode::VisitAttraction — moved to real matcher above
        // TriggerMode::BecomesCrewed — moved to real matcher below
        // TriggerMode::BecomesPlotted — moved to real matcher above
        // TriggerMode::BecomesSaddled — moved to real matcher below
    ];

    for mode in unimplemented_modes {
        r.insert(mode, match_unimplemented);
    }

    // CR 702.100a: Evolve — fires when a creature the trigger controller
    // controls enters the battlefield. build_evolve_trigger sets
    // .destination(Battlefield); valid_card filtering and the power/toughness
    // intervening-if (CR 603.4) are handled downstream by
    // zone_change_clause_matches / check_trigger_condition respectively.
    r.insert(TriggerMode::Evolve, match_changes_zone);
    // CR 702.100b: "Whenever [a creature] evolves" fires only when the
    // evolve ability's resolution actually put one or more +1/+1 counters on it.
    r.insert(TriggerMode::Evolved, match_evolved);
    r.insert(TriggerMode::GotchaSaid, match_gotcha_said);
    r.insert(TriggerMode::Touched, match_touched);

    // CR 702.122e: Crew trigger matchers
    r.insert(TriggerMode::Crewed, match_vehicle_crewed);
    r.insert(TriggerMode::BecomesCrewed, match_vehicle_crewed);

    // CR 702.184a: Station trigger matcher — "Whenever ~ is stationed" fires
    // when the station ability resolves for this specific Spacecraft.
    r.insert(TriggerMode::Stationed, match_stationed);

    // CR 702.171a + CR 702.171b: Saddle trigger matchers — "Whenever ~ is
    // saddled" fires when the saddle ability resolves for this specific Mount.
    r.insert(TriggerMode::Saddled, match_saddled);
    r.insert(TriggerMode::BecomesSaddled, match_saddled);

    // CR 702.122 + CR 702.171c: Actor-side Saddle/Crew matchers — consult
    // `valid_card` against event.creatures via matches_target_filter so that
    // compound subjects (e.g., Tiana) fire on the non-self branch.
    r.insert(TriggerMode::Crews, match_crews);
    r.insert(TriggerMode::Saddles, match_saddles);
    r.insert(TriggerMode::SaddlesOrCrews, match_saddles_or_crews);

    // CR 702.49a: Ninjutsu activation trigger
    r.insert(TriggerMode::NinjutsuActivated, match_ninjutsu_activated);
    // CR 702.107a + CR 702.142b + CR 702.177a + CR 702.193a:
    // keyword ability activation triggers
    for tag in [
        AbilityTag::Boast,
        AbilityTag::Exhaust,
        AbilityTag::Outlast,
        AbilityTag::PowerUp,
    ] {
        r.insert(
            TriggerMode::KeywordAbilityActivated(tag),
            match_keyword_ability_activated,
        );
    }
    // CR 602.1 + CR 605.1a: generic non-mana ability activation trigger
    // (Burning-Tree Shaman, Flamescroll Celebrant).
    r.insert(TriggerMode::AbilityActivated, match_ability_activated);
    // CR 606.2: loyalty-ability activation trigger (Chandra's Regulator,
    // Elspeth's Talent, Rowan's Talent, Keral Keep Disciples).
    r.insert(
        TriggerMode::LoyaltyAbilityActivated,
        match_loyalty_ability_activated,
    );

    // Avatar crossover: bending trigger matchers
    r.insert(TriggerMode::Firebend, match_firebend);
    r.insert(TriggerMode::Airbend, match_airbend);
    r.insert(TriggerMode::Earthbend, match_earthbend);
    r.insert(TriggerMode::Waterbend, match_waterbend);
    r.insert(TriggerMode::ElementalBend, match_elemental_bend);

    r
}

// ---------------------------------------------------------------------------
// Helper: check ValidCard filter using either typed TargetFilter or string filter
// ---------------------------------------------------------------------------

/// Extracts an event-subject identifier from an exact source context.
///
/// This is for event attribution only (for example, "this creature attacks").
/// Source-relative characteristics, controller, attachments, and filters must
/// instead read `source_context.source_read(state)` or use a
/// `FilterContext::from_trigger_source`; an ObjectId alone is never authority
/// to rebind a later incarnation. CR 400.7.
fn source_event_subject_id(source_context: &TriggerSourceContext) -> ObjectId {
    source_context.identity.reference.object_id
}

/// Check if the trigger's valid_card filter matches the given object.
/// Uses the TargetFilter typed field if set; otherwise no filter (passes).
pub(super) fn valid_card_matches(
    trigger: &TriggerDefinition,
    state: &GameState,
    object_id: ObjectId,
    source_context: &TriggerSourceContext,
) -> bool {
    match &trigger.valid_card {
        None => true,
        Some(filter) => target_filter_matches_object(state, object_id, filter, source_context),
    }
}

/// Check if the trigger's valid_source filter matches the given object.
pub(super) fn valid_source_matches(
    trigger: &TriggerDefinition,
    state: &GameState,
    object_id: ObjectId,
    source_context: &TriggerSourceContext,
) -> bool {
    match &trigger.valid_source {
        None => true,
        Some(filter) => target_filter_matches_object(state, object_id, filter, source_context),
    }
}

/// The identity of one damage event, as carried by `GameEvent::DamageDealt`
/// or by one source leg of `GameEvent::CombatDamageDealtToPlayer`.
#[derive(Clone, Copy)]
struct DamageEventSource<'a> {
    source_id: ObjectId,
    source_incarnation: Option<u64>,
    target: &'a TargetRef,
    amount: u32,
    is_combat: bool,
}

/// CR 400.7: the `ObjectIncarnationRef` set an aggregate combat-damage event
/// carries, resolved to the incarnation of one of its sources.
pub(super) fn combat_source_incarnation(
    source_incarnations: &[ObjectIncarnationRef],
    source_id: ObjectId,
) -> Option<u64> {
    source_incarnations
        .iter()
        .find(|source| source.object_id == source_id)
        .map(|source| source.incarnation)
}

/// CR 603.2 + CR 120.1 + CR 400.7: whether the source of one damage event
/// satisfies a damage trigger's source qualifier ("dealt damage by a red
/// instant or sorcery spell you control", "a creature you control deals
/// damage").
///
/// The qualifier describes the damage event, so it is answered by the source
/// as it was when it dealt the damage. While the source is still that object
/// (same incarnation, same zone) the live object is that source, and the live
/// read keeps every relation a damage snapshot does not carry (attachments,
/// token and commander status, counters). Once the source has become a new
/// object (CR 400.7) — a resolved spell put into its owner's graveyard or
/// exile, an Adventure back to its creature characteristics once off the
/// stack (CR 716.3b + CR 716.4), a permanent moved by the same resolution —
/// the live object no
/// longer describes the event, and the `DamageRecord` snapshot written when
/// the damage was dealt answers instead. The trigger source's own departure
/// keeps its existing departure-record path in `target_filter_matches_object`.
fn damage_event_source_matches(
    state: &GameState,
    filter: &TargetFilter,
    damage: DamageEventSource<'_>,
    source_context: &TriggerSourceContext,
) -> bool {
    if departed_subject_record(state, damage.source_id, source_context).is_none() {
        if let Some(record) = super::filter::damage_record_for_event(
            state,
            damage.source_id,
            damage.source_incarnation,
            damage.target,
            damage.amount,
            damage.is_combat,
        )
        .filter(|record| !damage_source_is_still_recorded_object(state, record))
        {
            return super::filter::matches_target_filter_on_damage_record_source(
                state,
                record,
                filter,
                &super::filter::FilterContext::from_trigger_source(source_context),
            );
        }
    }
    target_filter_matches_object(state, damage.source_id, filter, source_context)
}

/// CR 400.7: whether the live object at a damage record's source id is still
/// the object that dealt that damage — the recorded incarnation in the
/// recorded zone.
fn damage_source_is_still_recorded_object(state: &GameState, record: &DamageRecord) -> bool {
    state.objects.get(&record.source_id).is_some_and(|object| {
        object.zone == record.source_zone
            && record
                .source_incarnation
                .is_none_or(|incarnation| incarnation == object.incarnation)
    })
}

/// `valid_source_matches` for a damage trigger: the source qualifier is
/// evaluated for the damage event (see `damage_event_source_matches`).
fn valid_damage_source_matches(
    trigger: &TriggerDefinition,
    state: &GameState,
    damage: DamageEventSource<'_>,
    source_context: &TriggerSourceContext,
) -> bool {
    match &trigger.valid_source {
        None => true,
        Some(filter) => damage_event_source_matches(state, filter, damage, source_context),
    }
}

fn valid_source_controller_matches(
    trigger: &TriggerDefinition,
    state: &GameState,
    countered_by: ObjectId,
    countered_by_controller: PlayerId,
    source_context: &TriggerSourceContext,
) -> bool {
    match &trigger.valid_source {
        None => true,
        Some(TargetFilter::Typed(TypedFilter {
            controller: Some(ControllerRef::You),
            type_filters,
            properties,
            ..
        })) if type_filters.is_empty() && properties.is_empty() => {
            source_context.source_read(state).controller() == countered_by_controller
        }
        Some(TargetFilter::Typed(TypedFilter {
            controller: Some(ControllerRef::Opponent),
            type_filters,
            properties,
            ..
        })) if type_filters.is_empty() && properties.is_empty() => {
            source_context.source_read(state).controller() != countered_by_controller
        }
        Some(_) => valid_source_matches(trigger, state, countered_by, source_context),
    }
}

pub(crate) fn valid_player_matches(
    trigger: &TriggerDefinition,
    state: &GameState,
    player_id: PlayerId,
    source_context: &TriggerSourceContext,
) -> bool {
    let Some(filter) = &trigger.valid_target else {
        return true;
    };
    player_matches_filter(filter, state, player_id, source_context)
}

/// Check if a player matches a TargetFilter directly.
/// Shared implementation used by both `valid_player_matches` (from trigger.valid_target)
/// and `match_damage_done` (from explicit damage target filter).
fn player_matches_filter(
    filter: &TargetFilter,
    state: &GameState,
    player_id: PlayerId,
    source_context: &TriggerSourceContext,
) -> bool {
    let trigger_controller = source_context.source_read(state).controller();
    player_matches_filter_as(filter, state, player_id, trigger_controller, source_context)
}

/// [`player_matches_filter`] with an explicit "you" (CR 109.5). Callers whose
/// trigger looks back in time (CR 603.10d) pass the pre-event controller, which
/// can differ from the source's live controller when the source itself changed
/// hands.
fn player_matches_filter_as(
    filter: &TargetFilter,
    state: &GameState,
    player_id: PlayerId,
    trigger_controller: PlayerId,
    source_context: &TriggerSourceContext,
) -> bool {
    // CR 102.3: In games between teams, teammates are not opponents; use the
    // shared team-topology authority for every opponent-scoped player filter.
    match filter {
        TargetFilter::Player => true,
        TargetFilter::AllPlayers => true,
        TargetFilter::Controller => trigger_controller == player_id,
        // In team games, opponents are players on other teams;
        // teammates are not opponents even though their player IDs differ.
        TargetFilter::Opponent => crate::game::players::is_opponent(state, trigger_controller, player_id),
        TargetFilter::Typed(TypedFilter {
            controller: Some(ControllerRef::You),
            ..
        }) => trigger_controller == player_id,
        TargetFilter::Typed(TypedFilter {
            controller: Some(ControllerRef::Opponent),
            ..
        }) => crate::game::players::is_opponent(state, trigger_controller, player_id),
        TargetFilter::SourceChosenPlayer => source_context
            .source_read(state)
            .lki()
            .chosen_attributes
            .iter()
            .any(|choice| matches!(choice, crate::types::ability::ChosenAttribute::Player(chosen) if *chosen == player_id)),
        // CR 303.4b + CR 303.4m: "enchanted player" is the player the source
        // permanent is attached to.
        TargetFilter::AttachedTo
        | TargetFilter::Typed(TypedFilter {
            controller: Some(ControllerRef::EnchantedPlayer),
            ..
        }) => {
            source_context
                .source_read(state)
                .attached_to()
                .and_then(|host| host.as_player())
                == Some(player_id)
        }
        // CR 303.4e + CR 109.4: "enchanted [permanent]'s controller" — for an Aura
        // phase trigger the scoped player is the CONTROLLER of the permanent the
        // source is attached to (per CR 303.4e this may differ from the Aura's own
        // controller). Resolves the attached object's current controller; a source
        // attached to a player (not an object) or unattached never matches, so the
        // trigger stays inert until the Aura is on a creature.
        TargetFilter::ParentTargetController => {
            source_context
                .source_read(state)
                .attached_to()
                .and_then(|host| host.as_object())
                .and_then(|obj_id| state.objects.get(&obj_id))
                .map(|obj| obj.controller)
                == Some(player_id)
        }
        // CR 102.1 + CR 603.2: the candidate player must satisfy an arbitrary
        // player predicate. Delegates to the single-authority player-scope
        // matcher rather than re-implementing any predicate here.
        //
        // `trigger_controller` is the trigger's "you" (CR 109.5): the TRIGGER
        // SOURCE's controller, or the caller's look-back perspective — NOT the
        // attacking player. The `PlayerRelation` in the payload is relative to it.
        //
        // This arm is load-bearing: the `_ => true` fallback below is
        // fail-OPEN, so omitting it would make every `PlayerMatching` predicate
        // match every player with no compile error.
        TargetFilter::PlayerMatching { player } => crate::game::effects::matches_player_scope(
            state,
            player_id,
            player,
            trigger_controller,
            source_event_subject_id(source_context),
        ),
        // CR 608.2b + CR 608.2c: the two leaves a delayed condition's slot
        // binder writes into a player-axis filter slot
        // (`effects::delayed_trigger::bind_parent_slots_from_root`): a declared
        // player slot bound to that one player, and a slot with no referent —
        // an illegal target, whose information "fails to determine" — bound to
        // the leaf that matches nothing. Both are load-bearing for the same
        // reason as the arm above — the fallback below is fail-OPEN, and
        // without them a dead slot would match every player (PR #8881).
        TargetFilter::SpecificPlayer { id } => *id == player_id,
        // CR 603.2e + CR 201.5: An object-source SelfRef can never match a player.
        TargetFilter::SelfRef | TargetFilter::None => false,
        // The binder leaves those leaves under the boolean shape the condition
        // was written in (`Not { slot }`, `Or { slot, slot }`, `And { … }`), so
        // the shape has to be evaluated here rather than fall through to the
        // wildcard — `Not { SpecificPlayer }` is "every player but that one",
        // not "every player". Each member is judged by this same function, so a
        // member the fallback does not describe still reads as the wildcard it
        // reads as at top level. No printed trigger carries a `Not` or `And`
        // in a player-axis slot, and every member of the printed `Or`s there
        // ("a player or planeswalker", "an opponent or a battle") is a `Player`
        // leaf, an opponent leaf or a bare type leaf that reads as the
        // wildcard, so they match exactly as they did through the fallback
        // (PR #8881).
        TargetFilter::Not { filter } => {
            !player_matches_filter_as(filter, state, player_id, trigger_controller, source_context)
        }
        TargetFilter::Or { filters } => filters.iter().any(|filter| {
            player_matches_filter_as(filter, state, player_id, trigger_controller, source_context)
        }),
        TargetFilter::And { filters } => filters.iter().all(|filter| {
            player_matches_filter_as(filter, state, player_id, trigger_controller, source_context)
        }),
        _ => true,
    }
}

/// CR 120.3 + CR 102.2: True when a damage-recipient `valid_target` names a
/// *player* and therefore can never be satisfied by an object recipient.
///
/// Covers the player-scope filters the parser emits for "deals [combat] damage
/// to a player / to an opponent / to you": `Player`, `Controller`, and the
/// controller-only `Typed` scope (empty `type_filters` and `properties`, only a
/// `controller` set) that `player_matches_filter` treats as "you"/"an opponent".
/// A `Typed` filter carrying any type constraint or property is a genuine object
/// filter (e.g. "to a creature an opponent controls") and is excluded here.
pub(super) fn is_player_scope_damage_filter(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Player
        | TargetFilter::AllPlayers
        | TargetFilter::Controller
        | TargetFilter::Opponent => true,
        TargetFilter::Typed(TypedFilter {
            type_filters,
            controller: Some(_),
            properties,
        }) => type_filters.is_empty() && properties.is_empty(),
        // CR 120.3 + CR 102.2: a damage recipient described by a PLAYER
        // predicate ("deals damage to a player who has more life than you") is a
        // player recipient, never an object one. Decided, not defaulted: the
        // `_ => false` tail below would silently misclassify it as an object
        // filter. Cartographer's Hawk exercises this event-time player-relative
        // damage-recipient shape; the unit test keeps future changes deliberate.
        TargetFilter::PlayerMatching { .. } => true,
        // CR 120.3: a latched player recipient ("the player who cast <granter>").
        TargetFilter::SpecificPlayer { .. } => true,
        _ => false,
    }
}

/// CR 120.3 + CR 102.2: True when a damage-recipient `valid_target` *can* be
/// satisfied by a player recipient.
///
/// Also the authority for attachment hosts (CR 303.4b): an Attached/Unattach
/// trigger's host filter matches a player host only when this holds, so an
/// object host phrase ("a creature you control") never matches a Curse's player.
///
/// This is the player-arm dual of [`is_player_scope_damage_filter`]: a player
/// recipient must be rejected only when the filter names an object and could
/// never be a player (e.g. `Typed([Creature])`, `Typed([Planeswalker])`). A
/// pure player-scope filter trivially qualifies, and a mixed disjunction such as
/// "a player or planeswalker" (`Or { Player, Typed([Planeswalker]) }`, emitted by
/// `parse_damage_to_qualifier`) qualifies through its player-scope leg — so
/// Hunter's Insight's "deals combat damage to a player or planeswalker" still
/// fires on combat damage to a player. An `And` qualifies only when every
/// conjunct can match a player (no printed damage recipient uses this shape
/// today, but the recursion keeps the predicate total).
fn damage_recipient_filter_can_match_player(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Or { filters } => {
            filters.iter().any(damage_recipient_filter_can_match_player)
        }
        TargetFilter::And { filters } => {
            filters.iter().all(damage_recipient_filter_can_match_player)
        }
        // CR 303.4m + CR 120.1: "to enchanted player" — a player recipient when
        // the source is attached to a player; `player_matches_filter` then
        // checks that the damaged player is that host. Not player-scope for the
        // object arm: an Aura on a permanent names that object instead.
        TargetFilter::AttachedTo => true,
        // A pure object `Typed` filter (type constraints, no player-compatible
        // controller-only scope) can never be a player; everything else the
        // parser emits for a player recipient is covered by the player-scope
        // classifier.
        other => is_player_scope_damage_filter(other),
    }
}

/// Basic runtime matching of a TargetFilter against a game object.
/// Handles the common filter patterns used in triggers.
pub(super) fn target_filter_matches_object(
    state: &GameState,
    object_id: ObjectId,
    filter: &TargetFilter,
    source_context: &TriggerSourceContext,
) -> bool {
    match filter {
        TargetFilter::None => false,
        TargetFilter::Player => false,
        // CR 118.12a: unless-payer population — never matches an object.
        TargetFilter::AllPlayers => false,
        TargetFilter::Controller => false,
        TargetFilter::SourceController => false,
        // CR 102.3: Opponent is a player reference, never an object.
        TargetFilter::Opponent => false,
        // CR 109.5: OriginalController is a player reference, not an object.
        TargetFilter::OriginalController => false,
        TargetFilter::ScopedPlayer | TargetFilter::ChoiceResult | TargetFilter::ChoiceAssignment { .. } => false,
        // SpecificPlayer scopes to a player, not an object — never matches an object.
        TargetFilter::SpecificPlayer { .. } => false,
        // CR 607 (by analogy): PlayerWhoChoseLabel scopes to players, not objects.
        TargetFilter::PlayerWhoChoseLabel { .. } => false,
        // CR 102.1: PlayerMatching scopes to players, not objects — it is
        // evaluated on the player axis by `player_matches_filter`.
        TargetFilter::PlayerMatching { .. } => false,
        // CR 102.1 + CR 103.1: Neighbor scopes to a seating-relative player,
        // not an object — never matches an object.
        TargetFilter::Neighbor { .. } => false,
        TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSource
        | TargetFilter::CastingSpell
        | TargetFilter::EventTarget
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::AttackedPlayerOrPlaneswalker
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        // CR 108.3 + CR 508.1d: per-member owner anchor — resolved per affected
        // member at install, meaningless as a fire-time object predicate.
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::SourceChosenPlayer
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::StackAbility { .. }
        | TargetFilter::StackSpell
        | TargetFilter::Owner => false,
        TargetFilter::Any
        | TargetFilter::SelfRef
        // CR 201.5a: a source-relative object ref; delegates like the other object refs.
        | TargetFilter::GrantingObject { .. }
        | TargetFilter::OriginalSource
        | TargetFilter::SourceOrPaired
        | TargetFilter::Typed(_)
        | TargetFilter::Not { .. }
        | TargetFilter::Or { .. }
        | TargetFilter::And { .. }
        | TargetFilter::SpecificObject { .. }
        | TargetFilter::AttachedTo
        | TargetFilter::LastCreated
        | TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged
        | TargetFilter::CostPaidObject
        | TargetFilter::AmassedArmy
        | TargetFilter::ChosenCard
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::TrackedSetFiltered { .. }
        | TargetFilter::ExiledBySource
        | TargetFilter::HasChosenName
        | TargetFilter::ChosenDamageSource { .. }
        | TargetFilter::Named { .. } => match departed_subject_record(state, object_id, source_context)
        {
            // CR 603.10 + CR 400.7: the event happened while this source was
            // still on the battlefield and a later instruction of the same
            // resolution moved it (CR 608.2c). The post-move object is a new
            // object, so the subject is read as it last existed on the
            // battlefield: its own departure record.
            Some(record) => super::filter::matches_target_filter_on_zone_change_record(
                state,
                record,
                filter,
                &super::filter::FilterContext::from_trigger_source(source_context),
            ),
            None => super::filter::matches_target_filter(
                state,
                object_id,
                filter,
                &super::filter::FilterContext::from_trigger_source(source_context),
            ),
        },
    }
}

/// CR 603.10 + CR 400.7 + CR 608.2h: the battlefield-departure record that
/// answers a subject question about `object_id` for a source matched in its
/// departure window, or `None` for every ordinary (live) match.
///
/// `Some` only when all three hold: the collector marked this match
/// `DepartureWindow`, the subject is the source itself, and the ledger holds
/// the departure row of exactly the source's incarnation. Anything else fails
/// closed to the live read, which for a departed source matches nothing.
pub(super) fn departed_subject_record<'a>(
    state: &'a GameState,
    object_id: ObjectId,
    source_context: &TriggerSourceContext,
) -> Option<&'a crate::types::game_state::ZoneChangeRecord> {
    if source_context.subject_scope
        != crate::types::game_state::SubjectIncarnationScope::DepartureWindow
        || object_id != source_context.identity.reference.object_id
    {
        return None;
    }
    crate::types::game_state::exact_battlefield_departure_row(
        state,
        source_context.identity.reference,
    )
}

/// CR 122.1 + CR 603.10: how many `counter_type` counters the subject of a
/// counter event has at the event's boundary. A source matched in its
/// departure window reads its departure record's last-known counters (the
/// latest battlefield view of that incarnation); every other match reads the
/// live object. A departure record without its source context fails closed.
fn subject_counters_at_event_boundary(
    state: &GameState,
    object_id: ObjectId,
    counter_type: &crate::types::counter::CounterType,
    source_context: &TriggerSourceContext,
) -> Option<u32> {
    match departed_subject_record(state, object_id, source_context) {
        Some(record) => record.trigger_source_context().map(|context| {
            context
                .lki
                .counters
                .read(Reader::Ability)
                .get(counter_type)
                .copied()
                .unwrap_or(0)
        }),
        None => Some(
            state
                .objects
                .get(&object_id)
                .and_then(|obj| obj.counters(Reader::Ability).get(counter_type).copied())
                .unwrap_or(0),
        ),
    }
}

/// CR 603.2c: Count subjects matching `valid_card` in the events that fired a
/// batched trigger. Building block for "Whenever one or more <FILTER>
/// <verb>, do <X> that many <thing>" patterns (The Ur-Dragon's attack-and-draw
/// trigger, etc.).
///
/// An unfiltered firing made only of `Discarded` reports ("Whenever you
/// discard one or more cards, ... that much", Magmakin Artillerist) counts one
/// card per report: `Some(n)`, which `quantity.rs` reads ahead of the scalar
/// event amount. The firing holds only one occurrence's discards — the
/// discard resolver collects each completed instruction on its own
/// (`triggers::collect_completed_hand_discard`, CR 608.2c), so two discard
/// instructions in sequence never share a count. A standalone instruction that
/// replacement prompts pause is still one simultaneous discard (CR 608.2f):
/// its pauses hold the cards already discarded and its completion collects
/// them with the rest as one firing, before the next written instruction runs
/// (`triggers::collect_completed_paused_instruction_discards`; Mind Rot's two
/// cards under Library of Leng count two).
///
/// Otherwise returns `None` when the count is undefined — `valid_card` is
/// absent or is `SelfRef` (the trigger source is its own subject and the
/// "that many" math degenerates to 1). Callers fall back to the existing
/// `EventContextAmount` cascade in `quantity.rs`.
pub(crate) fn count_trigger_subjects_in_batch(
    state: &GameState,
    valid_card: Option<&TargetFilter>,
    source_context: &TriggerSourceContext,
    events: &[GameEvent],
) -> Option<u32> {
    let filter = match valid_card {
        Some(f) if !matches!(f, TargetFilter::SelfRef) => f,
        // CR 701.9a: "Whenever you discard one or more cards, ... that much"
        // (Magmakin Artillerist) has no card filter — every card discarded in
        // this occurrence counts, one card per `Discarded` report.
        None if !events.is_empty()
            && events
                .iter()
                .all(|event| matches!(event, GameEvent::Discarded { .. })) =>
        {
            return Some(usize_to_u32_saturating(events.len()));
        }
        _ => return None,
    };
    let count = events.iter().fold(0u32, |acc, event| {
        acc.saturating_add(count_matching_trigger_event_subjects(
            state,
            source_context,
            filter,
            event,
        ))
    });
    Some(count)
}

/// CR 603.2c: Count object subjects carried by a single `GameEvent` for
/// trigger filter matching. Grows by event family as new "one or more
/// <FILTER> <verb>" patterns land. Variants without an object subject count 0.
fn count_matching_trigger_event_subjects(
    state: &GameState,
    source_context: &TriggerSourceContext,
    filter: &TargetFilter,
    event: &GameEvent,
) -> u32 {
    let matches = |id| target_filter_matches_object(state, id, filter, source_context);
    let count_slice =
        |ids: &[ObjectId]| usize_to_u32_saturating(ids.iter().filter(|id| matches(**id)).count());
    let count_one = |id| u32::from(matches(id));
    match event {
        GameEvent::AttackersDeclared { attacker_ids, .. } => count_slice(attacker_ids),
        GameEvent::CreatureExerted { object_id, .. } => count_one(*object_id),
        GameEvent::CreatureEnlisted { attacker, .. } => count_one(*attacker),
        GameEvent::ArmyAmassed { object_id, .. } => count_one(*object_id),
        // CR 701.44c: the exploring permanent is judged on the event's
        // snapshot (its LKI when it has left), the same predicate
        // `match_explored` uses; a redacted viewer copy counts nothing.
        // CR 702.26b + CR 702.26d: a phased-out explorer counts for nothing
        // (`explorer_observable`, also as `match_explored` uses it).
        GameEvent::Explored { explorer, .. } => explorer.as_deref().map_or(0, |explorer| {
            u32::from(
                explorer_observable(state, explorer)
                    && observed_subject_matches_filter(
                        state,
                        Some(filter),
                        explorer,
                        source_context,
                    ),
            )
        }),
        GameEvent::ObjectTouched { object_id, .. } => count_one(*object_id),
        // Un-card events carry no object subject.
        GameEvent::UnTellPerformed { .. }
        | GameEvent::PhraseSaid { .. }
        | GameEvent::GotchaSaid { .. } => 0,
        GameEvent::ZoneChanged { object_id, .. }
        | GameEvent::Discarded { object_id, .. }
        // CR 701.17a + CR 603.2c: one milled card per event, so a batched
        // "X is the number of nonland cards milled this way" (The Wise Mothman)
        // folds one matching subject per `Milled`.
        | GameEvent::Milled { object_id, .. }
        | GameEvent::SpellCast { object_id, .. }
        | GameEvent::TokenCreated { object_id, .. }
        | GameEvent::CreatureDestroyed { object_id, .. }
        | GameEvent::Evolved { object_id }
        | GameEvent::PermanentSacrificed { object_id, .. }
        | GameEvent::ControllerChanged { object_id, .. }
        | GameEvent::PermanentTapped { object_id, .. }
        | GameEvent::PermanentUntapped { object_id }
        | GameEvent::StickerPlaced { object_id, .. } => count_one(*object_id),
        // CR 702.140c + CR 731.2c: the merged (surviving) permanent is the subject.
        GameEvent::Mutated { merged_id, .. } => count_one(*merged_id),
        // Unstable Host/Augment combine also makes the surviving Host permanent
        // the observable subject for generic object-scoped event helpers.
        GameEvent::Augmented { merged_id, .. } => count_one(*merged_id),
        // CR 701.42a: the melded permanent is the event's subject.
        GameEvent::Melded { object_id, .. } => count_one(*object_id),
        GameEvent::ContraptionAssembled { object_id, .. } => count_one(*object_id),
        GameEvent::ContraptionCranked { contraption_id, .. } => count_one(*contraption_id),
        // Object target events yield the affected object as subject. Player
        // target events carry no object subject; player scoping lives on
        // `valid_target`.
        GameEvent::BecomesTarget { target, .. } => match target {
            TargetRef::Object(id) => count_one(*id),
            TargetRef::Player(_) => 0,
        },
        // CR 120.4b + CR 608.2c: like `CounterAdded` below, a damage event's
        // batch amount is the DAMAGE dealt to matching recipients, not a
        // recipient headcount — "one or more creatures you control are dealt
        // damage, you gain that much life" reads the damage. A headcount here
        // would shadow the event's own magnitude in `EventContextAmount`.
        GameEvent::DamageDealt { target, amount, .. } => match target {
            TargetRef::Object(id) if matches(*id) => *amount,
            TargetRef::Object(_) | TargetRef::Player(_) => 0,
        },
        // CR 603.2c + CR 608.2: For a batched "one or more counters are put on
        // <FILTER>" trigger whose effect reads "that much"/`EventContextAmount`
        // (All Will Be One), the batch amount is the NUMBER OF COUNTERS placed by
        // the triggering event(s) on matching objects — not a subject headcount.
        // This helper otherwise returns a matching-*subject* count; for
        // `CounterAdded` it deliberately DIVERGES and returns the counter
        // MAGNITUDE on matching objects, so the folded batch total in
        // `count_trigger_subjects_in_batch` equals total counters placed, read at
        // CR 608.2 resolution as the card's "that much". Non-batched `CounterAdded`
        // triggers never reach this arm — they resolve their amount via
        // `extract_amount_from_event` (subject_match_count is `None` off the
        // batched path).
        GameEvent::CounterAdded {
            object_id, count, ..
        } => {
            if matches(*object_id) {
                *count
            } else {
                0
            }
        }
        // CR 603.2c + CR 122.1: the removal mirror of `CounterAdded` above. A
        // batched "one or more counters are removed from <FILTER>" trigger whose
        // effect reads "that much" (`EventContextAmount`) reads the NUMBER OF
        // COUNTERS removed from matching objects, not a subject headcount —
        // a headcount here would outrank the event's own magnitude in the
        // `EventContextAmount` cascade.
        GameEvent::CounterRemoved {
            object_id, count, ..
        } => {
            if matches(*object_id) {
                *count
            } else {
                0
            }
        }
        GameEvent::GameStarted
        | GameEvent::TurnStarted { .. }
        | GameEvent::PhaseChanged { .. }
        | GameEvent::PhaseChangedFor { .. }
        | GameEvent::PriorityPassed { .. }
        | GameEvent::SpellCopied { .. }
        | GameEvent::XValueChosen { .. }
        | GameEvent::AbilityActivated { .. }
        | GameEvent::LifeChanged { .. }
        | GameEvent::ManaAdded { .. }
        | GameEvent::TappedForMana { .. }
        | GameEvent::ManaAbilityProduced { .. }
        | GameEvent::ManaPoolEmptied { .. }
        | GameEvent::ManaBurn { .. }
        | GameEvent::ManaRecolored { .. }
        | GameEvent::PlayerLost { .. }
        | GameEvent::MulliganStarted
        | GameEvent::CardsDrawn { .. }
        | GameEvent::CardDrawn { .. }
        | GameEvent::PermanentPhasedOut { .. }
        | GameEvent::PermanentPhasedIn { .. }
        | GameEvent::PlayerPhasedOut { .. }
        | GameEvent::PlayerPhasedIn { .. }
        | GameEvent::LandPlayed { .. }
        | GameEvent::StackPushed { .. }
        // CR 603.2: an ability triggering names no object subject of its own;
        // its cause subjects belong to the observer matcher.
        | GameEvent::AbilityTriggered { .. }
        | GameEvent::StackResolved { .. }
        | GameEvent::DamageCleared { .. }
        | GameEvent::GameOver { .. }
        // CR 733.2: a halted-resolution notification carries no trigger subject.
        | GameEvent::ResolutionHalted { .. }
        | GameEvent::ShortcutRepetition { .. }
        | GameEvent::DamagePrevented { .. }
        | GameEvent::SpellCountered { .. }
        | GameEvent::EmblemCreated { .. }
        // CR 734.1: no abilities trigger from an undone cast, so it names no subject.
        | GameEvent::SpellCastCancelled { .. }
        | GameEvent::ObjectIntensified { .. }
        | GameEvent::ExtraTurnCreated { .. }
        | GameEvent::ObjectConjured { .. }
        | GameEvent::CardCopyCreated { .. }
        | GameEvent::EffectResolved { .. }
        | GameEvent::Attached { .. }
        | GameEvent::Unattached { .. }
        // CR 116.2c: carries a group key and a player, no object subject to
        // count for a "one or more <FILTER> …" trigger filter.
        | GameEvent::ContinuousEffectEnded { .. }
        | GameEvent::BlockersDeclared { .. }
        // Mirrors BlockersDeclared: the "becomes blocked" trigger uses the
        // dedicated matcher, not this generic per-object count helper.
        | GameEvent::AttackerBecameBlocked { .. }
        | GameEvent::AttackerBecameBlockedByFilteredBlocker { .. }
        | GameEvent::CombatTaxPaid { .. }
        | GameEvent::CombatTaxDeclined { .. }
        | GameEvent::VehicleCrewed { .. }
        | GameEvent::Stationed { .. }
        | GameEvent::Saddled { .. }
        | GameEvent::ReplacementApplied { .. }
        | GameEvent::Transformed { .. }
        // No printed flip card has a trigger that fires on flipping (a design
        // fact about the card pool, not a CR statement), so — like `Transformed`
        // above — this event carries no per-object trigger subject in this
        // generic helper.
        | GameEvent::Flipped { .. }
        | GameEvent::Specialized { .. }
        | GameEvent::DayNightChanged { .. }
        | GameEvent::TurnedFaceUp { .. }
        | GameEvent::TurnedFaceDown { .. }
        | GameEvent::CardsRevealed { .. }
        | GameEvent::ChosenNumbersRevealed { .. }
        | GameEvent::CombatDamageDealtToPlayer { .. }
        | GameEvent::PlayerEliminated { .. }
        | GameEvent::CrimeCommitted { .. }
        | GameEvent::Cycled { .. }
        | GameEvent::PlayerPerformedAction { .. }
        | GameEvent::Regenerated { .. }
        | GameEvent::CreatureSuspected { .. }
        | GameEvent::CreatureNoLongerSuspected { .. }
        | GameEvent::Detained { .. }
        | GameEvent::BecamePrepared { .. }
        | GameEvent::BecameUnprepared { .. }
        | GameEvent::CaseSolved { .. }
        | GameEvent::ClassLevelGained { .. }
        | GameEvent::MonarchChanged { .. }
        | GameEvent::CityBlessingGained { .. }
        | GameEvent::EnduringStoryGained { .. }
        | GameEvent::DieRolled { .. }
        // CR 706.6: an ignored (dropped) die carries no object subject and is
        // never a rules roll.
        | GameEvent::DieRollIgnored { .. }
        | GameEvent::CoinFlipped { .. }
        | GameEvent::RingTemptsYou { .. }
        | GameEvent::RoomEntered { .. }
        | GameEvent::RoomDoorUnlocked { .. }
        | GameEvent::BecomesPlotted { .. }
        | GameEvent::DungeonCompleted { .. }
        | GameEvent::Planeswalked { .. }
        | GameEvent::ChaosEnsued { .. }
        | GameEvent::PlanarDieRolled { .. }
        | GameEvent::SchemeSetInMotion { .. }
        | GameEvent::SchemeAbandoned { .. }
        | GameEvent::InitiativeTaken { .. }
        | GameEvent::AttractionOpened { .. }
        | GameEvent::AttractionsRolledToVisit { .. }
        | GameEvent::AttractionVisited { .. }
        | GameEvent::Firebend { .. }
        | GameEvent::Airbend { .. }
        | GameEvent::Earthbend { .. }
        | GameEvent::Waterbend { .. }
        | GameEvent::CompanionRevealed { .. }
        | GameEvent::CompanionMovedToHand { .. }
        | GameEvent::NinjutsuActivated { .. }
        | GameEvent::KeywordAbilityActivated { .. }
        | GameEvent::CreatureExploited { .. }
        | GameEvent::EnergyChanged { .. }
        | GameEvent::SpeedChanged { .. }
        | GameEvent::PlayerCounterChanged { .. }
        | GameEvent::ManaExpended { .. }
        | GameEvent::Clash { .. }
        | GameEvent::PhysicalContestStarted { .. }
        | GameEvent::PhysicalContestResolved { .. }
        | GameEvent::VoteCast { .. }
        | GameEvent::CardNamed { .. }
        | GameEvent::VoteResolved { .. }
        | GameEvent::PowerToughnessChanged { .. }
        | GameEvent::CascadeMissed { .. }
        | GameEvent::CardPredicateGuessMade { .. }
        | GameEvent::FaceDilemmaPlaced { .. }
        | GameEvent::DebugActionUsed { .. }
        | GameEvent::DebugPermissionGranted { .. }
        | GameEvent::DebugPermissionRevoked { .. }
        | GameEvent::StartingPlayerContest { .. }
        | GameEvent::Foretold { .. }
        | GameEvent::BecameForetold { .. }
        // CR 715.2: names a Saga, but chapter-ability meta-triggers are never
        // batched ("one or more" has no reading over chapter resolutions).
        | GameEvent::SagaChapterAbilityResolved { .. }
        | GameEvent::LibraryPileDisclosed(_)
        | GameEvent::HiddenSearchViewed { .. } => 0,
    }
}

fn usize_to_u32_saturating(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn destination_constraint_names(
    destination: Option<&Zone>,
    constraint: &DestinationConstraint,
    zone: Zone,
) -> bool {
    destination == Some(&zone)
        || match constraint {
            DestinationConstraint::Equals(expected) => *expected == zone,
            DestinationConstraint::OneOf(zones) => zones.contains(&zone),
            DestinationConstraint::Any | DestinationConstraint::NotEquals(_) => false,
        }
}

/// The zone a card left when the trigger names its origin (CR 603.10a for a graveyard, CR 400.1
/// as the format modifies it for a library); a trigger naming none states no zone.
fn named_origin_zone(origin: &OriginConstraint, from: Option<Zone>) -> Option<Zone> {
    match origin {
        OriginConstraint::Equals(_) | OriginConstraint::OneOf(_) => from,
        OriginConstraint::Any | OriginConstraint::NotEquals(_) => None,
    }
}

/// CR 603.6c: whether a zone-change clause requires the object to have gone to a
/// particular zone. "Leaves the battlefield without dying" (`NotEquals`) names
/// only where it didn't go.
fn clause_names_destination(
    destination: Option<&Zone>,
    destination_constraint: &DestinationConstraint,
) -> bool {
    destination.is_some()
        || matches!(
            destination_constraint,
            DestinationConstraint::Equals(_) | DestinationConstraint::OneOf(_)
        )
}

fn destination_matches_constraint(zone: Zone, constraint: &DestinationConstraint) -> bool {
    match constraint {
        DestinationConstraint::Any => true,
        DestinationConstraint::Equals(expected) => zone == *expected,
        DestinationConstraint::NotEquals(excluded) => zone != *excluded,
        DestinationConstraint::OneOf(zones) => zones.contains(&zone),
    }
}

/// CR 603.6a + CR 603.10 + CR 603.10a: whether a zone-change half is an enters observer for a
/// move from `from` to `to`: the destination is the battlefield, and the half either names no
/// origin or names the battlefield as its destination. A half that names an origin without a
/// named battlefield destination is a leaves-a-zone observer (CR 603.10a). The single authority
/// for that split, read by the matcher (`zone_change_clause_matches`) and by the newcomer
/// classifier (`zone_change_observed_after`).
fn enters_observer_half(
    origin: &OriginConstraint,
    destination: Option<&Zone>,
    destination_constraint: &DestinationConstraint,
    from: Option<Zone>,
    to: Zone,
) -> bool {
    to == Zone::Battlefield
        && (named_origin_zone(origin, from).is_none()
            || destination_constraint_names(destination, destination_constraint, to))
}

/// CR 603.10a: whether a zone-change half that matches a move from `from` to `to` looks back in
/// time: it is not an enters half (`enters_observer_half`) and it names a battlefield or graveyard
/// origin ("leaves the battlefield", "leaves your graveyard"), or it names a hand or library
/// destination for an object moved from a zone all players can see.
fn zone_change_half_looks_back(
    origin: &OriginConstraint,
    destination: Option<&Zone>,
    destination_constraint: &DestinationConstraint,
    from: Option<Zone>,
    to: Zone,
) -> bool {
    if enters_observer_half(origin, destination, destination_constraint, from, to) {
        return false;
    }
    let names_look_back_origin = matches!(
        named_origin_zone(origin, from),
        Some(Zone::Battlefield | Zone::Graveyard)
    );
    let names_visible_move_to_hidden_zone = matches!(to, Zone::Hand | Zone::Library)
        && destination_constraint_names(destination, destination_constraint, to)
        && from.is_some_and(super::triggers::zone_is_visible_to_all_players);
    names_look_back_origin || names_visible_move_to_hidden_zone
}

/// CR 603.6a + CR 603.10 + CR 603.10a: whether an observer that exists only immediately after a
/// move from `from` to `to` (a newcomer of its own entry event) observes it through `trigger`:
/// some zone-change half of the definition matches the move's zones and does not look back. The
/// halves are read exactly as `match_changes_zone` reads them (the `zone_change_clauses` when
/// non-empty, else the scalar half). Subject filters (`valid_card`) are not read: no printed
/// definition has both an enters half and a look-back half that can match the same move, so the
/// zone-level half match decides.
///
/// Not the single CR 603.10a classifier: `triggers::trigger_observation_time`, which feeds the
/// logical-group latches, keys look-back on the event's origin zone instead of on the matching
/// half, so it classifies an enters half over a graveyard-origin move (Soul Warden over Storm of
/// Souls' return) as looking back where this classifier admits it (known divergence, unchanged).
pub(super) fn zone_change_observed_after(
    trigger: &TriggerDefinition,
    from: Option<Zone>,
    to: Zone,
) -> bool {
    let observed_after = |origin: &OriginConstraint,
                          destination: Option<&Zone>,
                          destination_constraint: &DestinationConstraint| {
        origin.matches_from(&from)
            && destination.is_none_or(|dest| *dest == to)
            && destination_matches_constraint(to, destination_constraint)
            && !zone_change_half_looks_back(origin, destination, destination_constraint, from, to)
    };
    if trigger.zone_change_clauses.is_empty() {
        observed_after(
            &zone_change_origin(trigger, None),
            trigger.destination.as_ref(),
            &trigger.destination_constraint,
        )
    } else {
        trigger.zone_change_clauses.iter().any(|clause| {
            observed_after(
                &clause.origin,
                clause.destination.as_ref(),
                &clause.destination_constraint,
            )
        })
    }
}

// ---------------------------------------------------------------------------
// Core Trigger Matchers (~20 with real logic)
// ---------------------------------------------------------------------------

/// CR 603.10 + CR 400.7: read the card types of the exact graveyard
/// incarnation. Keep the event's identity, ownership and departure facts.
fn graveyard_card_observation<'a>(
    state: &GameState,
    record: &'a crate::types::game_state::ZoneChangeRecord,
) -> Option<Cow<'a, crate::types::game_state::ZoneChangeRecord>> {
    use crate::game::game_object::ObjectIncarnationRefExt;
    use crate::types::identifiers::LEGACY_INCARNATION;

    if record.to_zone != Zone::Graveyard || !record.departure.is_moved() {
        return None;
    }
    let birth = record.from_zone.is_none() && record.entered_incarnation.is_some();
    let pin = if birth {
        let identity = record.trigger_source_context()?.identity;
        let entered = ObjectIncarnationRef::of(record.object_id, record.entered_incarnation?);
        if identity.expected_zone != Zone::Graveyard || identity.reference != entered {
            return None;
        }
        entered
    } else {
        record.recorded_zone_change_successor()?
    };
    let object = state.objects.get(&pin.object_id)?;
    let current = ObjectIncarnationRef::from_object(object);
    if current.object_id != pin.object_id || current.incarnation == LEGACY_INCARNATION {
        return None;
    }
    let (core, sub, supers, keywords) = if current == pin {
        if object.zone != Zone::Graveyard || !object.is_represented_by_a_card() {
            return None;
        }
        if birth {
            return (!record.is_token).then_some(Cow::Borrowed(record));
        }
        let types = &object.card_types;
        (
            &types.core_types,
            &types.subtypes,
            &types.supertypes,
            &object.keywords,
        )
    } else {
        // CR 108.2 + CR 731.2d: the departure lacks copy status. Only
        // physical representation can be read from the later incarnation.
        if current.incarnation <= pin.incarnation || !object.component_is_represented_by_a_card() {
            return None;
        }
        let departed = state.incarnation_departure_record(pin)?;
        if departed.from_zone != Some(Zone::Graveyard)
            || departed.trigger_source_context()?.identity.expected_zone != Zone::Graveyard
            || departed.recorded_turn_number != record.recorded_turn_number
            || departed.turn_zone_change_index <= record.turn_zone_change_index
            || departed.is_token
        {
            return None;
        }
        (
            &departed.core_types,
            &departed.subtypes,
            &departed.supertypes,
            &departed.keywords,
        )
    };
    let mut observation = Cow::Borrowed(record);
    if record.is_token
        || &record.core_types != core
        || &record.subtypes != sub
        || &record.supertypes != supers
        || &record.keywords != keywords
    {
        let projected = observation.to_mut();
        projected.core_types.clone_from(core);
        projected.subtypes.clone_from(sub);
        projected.supertypes.clone_from(supers);
        projected.keywords.clone_from(keywords);
        projected.is_token = false;
    }
    Some(observation)
}

/// CR 603.6 + CR 603.6c: Tests whether one zone-change event satisfies a single
/// origin/destination/valid_card clause. Shared by both the scalar
/// `match_changes_zone` path and the disjunctive `zone_change_clauses` path.
/// CR 603.10 + CR 611.3c: an enters observer's subject filter reads the entrant as it existed
/// immediately after its entry event, continuous effects in force at that time applied
/// (`filter::matches_target_filter_on_entry_observation`).
/// A leaves-a-zone half (CR 603.10a) reads the subject's zone-change record, its appearance
/// immediately before the event, whatever the destination.
#[allow(clippy::too_many_arguments)]
fn zone_change_clause_matches(
    origin: &OriginConstraint,
    destination: Option<&Zone>,
    destination_constraint: &DestinationConstraint,
    valid_card: Option<&TargetFilter>,
    from: &Option<Zone>,
    to: &Zone,
    record: &crate::types::game_state::ZoneChangeRecord,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    // CR 603.6c + CR 111.1: A zone-change event's `from` is `None` when the
    // object was created directly in `to` (token creation / emblem). Any
    // constraint that names a specific source zone cannot match such an event;
    // `OriginConstraint::Any` matches regardless.
    let origin_ok = origin.matches_from(from);
    if !origin_ok {
        return false;
    }
    if record.departure.left_game() {
        // CR 800.4a + CR 603.6c + CR 702.26k: an object that left the game with
        // its owner went to no zone, so only a leaves-the-battlefield clause sees
        // it: one naming the battlefield as origin and no destination it went to.
        if named_origin_zone(origin, *from) != Some(Zone::Battlefield)
            || !record
                .departure
                .observed_leaving_battlefield(clause_names_destination(
                    destination,
                    destination_constraint,
                ))
        {
            return false;
        }
    } else {
        if let Some(dest) = destination {
            if dest != to {
                return false;
            }
        }
        if !destination_matches_constraint(*to, destination_constraint) {
            return false;
        }
    }
    if let Some(filter) = valid_card {
        let ctx = super::filter::FilterContext::from_trigger_source(source_context);
        let departed = named_origin_zone(origin, record.from_zone);
        let enters_observer = enters_observer_half(
            origin,
            destination,
            destination_constraint,
            record.from_zone,
            *to,
        );
        // CR 603.6a + CR 603.10: an enters half reads the entrant immediately after the event.
        // CR 603.10a: a look-back half reads the zone-change record, which supplies the
        // subject's pre-move appearance. An "is/has" effect applied with battlefield entry
        // (CR 611.2e) is not part of that appearance. Syr Konrad, the Grim's "a creature card
        // leaves your graveyard" sees Enduring Innocence ("It's an enchantment. (It's not a
        // creature.)") leave as the enchantment creature card it was; Oglor, Devoted Assistant's
        // granted "When this card leaves your graveyard" matches by `SelfRef` against the record's
        // own pre-move identity, which only the entrant's pre-event card carries
        // (`triggers::event_subject_observes`).
        // CR 603.6c + CR 603.10: every other zone-change half observes immediately after the
        // event, so its subject filter reads the moved card as it appears in its destination
        // zone (e.g. a creature that was a land only on the battlefield is a creature card in
        // the graveyard for a "from anywhere" clause).
        let looks_back = zone_change_half_looks_back(
            origin,
            destination,
            destination_constraint,
            record.from_zone,
            *to,
        );
        let matches = if enters_observer {
            super::filter::matches_target_filter_on_entry_observation(
                state, record, departed, filter, &ctx,
            )
        } else if looks_back {
            super::filter::matches_target_filter_on_zone_change_record_licensed(
                state, record, departed, filter, &ctx,
            )
        } else {
            // CR 603.6c + CR 603.10: a card put into a graveyard from
            // anywhere is observed there, even when it came from the battlefield.
            // CR 712.6a + CR 716.4: library and graveyard use the same
            // front face and normal Adventure characteristics. Keep the
            // library snapshot usable even for a projected mill.
            if *to == Zone::Graveyard
                && *from != Some(Zone::Library)
                && destination_constraint_names(destination, destination_constraint, *to)
                && !zone_change_half_looks_back(
                    origin,
                    destination,
                    destination_constraint,
                    *from,
                    *to,
                )
            {
                let subject = if super::filter::filter_requires_card(filter) {
                    let Some(observation) = graveyard_card_observation(state, record) else {
                        return false;
                    };
                    observation
                } else {
                    // The departure record supplies a subject whose filter has no
                    // card noun; only a positive card term reads the graveyard face.
                    Cow::Borrowed(record)
                };
                super::filter::matches_target_filter_on_zone_change_record_licensed(
                    state, &subject, departed, filter, &ctx,
                )
            } else {
                super::filter::matches_target_filter_on_zone_change_after_event(
                    state, record, departed, filter, &ctx,
                )
            }
        };
        if !matches {
            return false;
        }
    }
    true
}

pub(crate) struct GroupedGraveyardTrigger<'a> {
    pub(crate) origin: OriginConstraint,
    destination: Option<&'a Zone>,
    constraint: &'a DestinationConstraint,
    pub(crate) filter: Option<&'a TargetFilter>,
}

/// CR 603.2c + CR 603.6c: one grouped event with a definite graveyard
/// destination. A clause replaces all scalar matchers, including the origin.
pub(crate) fn grouped_graveyard_trigger(
    def: &TriggerDefinition,
) -> Option<GroupedGraveyardTrigger<'_>> {
    if def.mode != TriggerMode::ChangesZoneAll
        || !super::triggers::groups_simultaneous_occurrences(def)
    {
        return None;
    }
    let (origin, destination, constraint, filter) = match def.zone_change_clauses.as_slice() {
        [] => (
            zone_change_origin(def, None),
            def.destination.as_ref(),
            &def.destination_constraint,
            def.valid_card.as_ref(),
        ),
        [clause] => (
            clause.origin.clone(),
            clause.destination.as_ref(),
            &clause.destination_constraint,
            clause.valid_card.as_ref(),
        ),
        _ => return None,
    };
    let graveyard = match destination {
        Some(zone) => *zone == Zone::Graveyard,
        None => match constraint {
            DestinationConstraint::Equals(zone) => *zone == Zone::Graveyard,
            DestinationConstraint::OneOf(zones) => zones.as_slice() == [Zone::Graveyard],
            DestinationConstraint::Any | DestinationConstraint::NotEquals(_) => false,
        },
    };
    (graveyard && destination_matches_constraint(Zone::Graveyard, constraint)).then_some(
        GroupedGraveyardTrigger {
            origin,
            destination,
            constraint,
            filter,
        },
    )
}

/// CR 603.2c: each admitted zone change supplies one card. A later change
/// of type or zone cannot alter this firing's "that many".
pub(super) fn count_admitted_subjects(
    state: &GameState,
    def: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    events: &[GameEvent],
) -> Option<u32> {
    // CR 603.6c + CR 603.10a: count only card arrivals observed in the
    // destination. A named departure can have a different subject.
    if grouped_graveyard_trigger(def).is_some_and(|group| {
        matches!(
            group.origin,
            OriginConstraint::Any | OriginConstraint::NotEquals(_)
        ) && group
            .filter
            .is_some_and(super::filter::filter_requires_card)
    }) {
        return Some(usize_to_u32_saturating(events.len()));
    }
    count_trigger_subjects_in_batch(state, def.valid_card.as_ref(), source_context, events)
}

/// CR 109.5 + CR 603.2c: look before the earliest member of this group,
/// including moves before the source entered or came under this player's control.
pub(super) fn prior_graveyard_arrival(
    state: &GameState,
    def: &TriggerDefinition,
    source: &TriggerSourceContext,
    admitted: &[GameEvent],
    event_batch: &[GameEvent],
) -> bool {
    if matches!(def.mode, TriggerMode::LifeGained | TriggerMode::LifeLost) {
        return false;
    }
    match def.event_occurrence.unwrap_or_default() {
        EventOccurrence::Any => return false,
        EventOccurrence::FirstEachTurn => {}
    }
    // Never admit a first event without a supported matcher and turn anchor.
    let Some(GroupedGraveyardTrigger {
        origin: OriginConstraint::Any,
        destination,
        constraint,
        filter: Some(filter),
    }) = grouped_graveyard_trigger(def)
    else {
        return true;
    };
    #[expect(clippy::disallowed_methods, reason = "chronological turn ledger index")]
    let Some((first_event, first)) = admitted
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged { record, .. }
                if record.recorded_turn_number == state.turn_number =>
            {
                Some((event, record.as_ref()))
            }
            _ => None,
        })
        .min_by_key(|(_, record)| record.turn_zone_change_index)
    else {
        return true;
    };

    // CR 700.1 + CR 603.2c: a suppressed co-departure is part of this event,
    // even though it contributes no subject. One delivery can span several events.
    let same_event = |row: &crate::types::game_state::ZoneChangeRecord| {
        !first.co_departed.is_empty()
            && event_batch.iter().any(|candidate| {
                matches!(candidate, GameEvent::ZoneChanged { record, .. }
                    if record.recorded_turn_number == row.recorded_turn_number
                        && record.turn_zone_change_index == row.turn_zone_change_index
                        && record.object_id == row.object_id)
                    && super::triggers::zone_changes_are_same_departure_batch(first_event, candidate)
            })
            // CR 400.7: the same pair of cards can leave together again after returning.
            && !state.zone_changes_this_turn.iter()
                .take(first.turn_zone_change_index)
                .skip(row.turn_zone_change_index + 1)
                .any(|between| between.object_id == first.object_id || between.object_id == row.object_id)
    };
    state
        .zone_changes_this_turn
        .iter()
        .take(first.turn_zone_change_index)
        .any(|row| {
            row.to_zone == Zone::Graveyard
                && zone_change_clause_matches(
                    &OriginConstraint::Any,
                    destination,
                    constraint,
                    Some(filter),
                    &row.from_zone,
                    &row.to_zone,
                    row,
                    source,
                    state,
                )
                && !same_event(row)
        })
}

// CR 603.6: ZoneChange triggers when an object enters or leaves a zone.
pub(super) fn match_changes_zone(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::ZoneChanged {
        object_id: _,
        from,
        to,
        record,
    } = event
    {
        // CR 603.2: A disjunctive zone-change trigger fires if the event matches
        // ANY of its clauses. When `zone_change_clauses` is non-empty it fully
        // supersedes the scalar `origin`/`origin_zones`/`destination`/`valid_card`
        // path (Syr Konrad's three-way "dies / put into graveyard / leaves
        // graveyard" disjunction).
        if !trigger.zone_change_clauses.is_empty() {
            return trigger.zone_change_clauses.iter().any(|clause| {
                zone_change_clause_matches(
                    &clause.origin,
                    clause.destination.as_ref(),
                    &clause.destination_constraint,
                    clause.valid_card.as_ref(),
                    from,
                    to,
                    record,
                    source_context,
                    state,
                )
            });
        }
        // Scalar single-clause path. CR 603.10a: `origin_zones` is a disjunctive
        // source-zone set that takes precedence over single-zone `origin` when
        // non-empty. CR 111.1: `from = None` (token creation) cannot satisfy a
        // trigger that names any specific origin zone.
        let origin = zone_change_origin(trigger, None);
        zone_change_clause_matches(
            &origin,
            trigger.destination.as_ref(),
            &trigger.destination_constraint,
            trigger.valid_card.as_ref(),
            from,
            to,
            record,
            source_context,
            state,
        )
    } else {
        false
    }
}

pub(super) fn match_changes_zone_all(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    // ChangesZoneAll triggers for any card changing zones, same logic
    match_changes_zone(event, trigger, source_context, state)
}

// CR 603.6d: DamageDone trigger fires on damage dealt events.

// CR 603.2c + CR 510.2: the plural player-recipient watcher observes the
// simultaneous combat damage step through its per-player aggregate records.
pub(super) fn is_whole_step_player_combat_damage(trigger: &TriggerDefinition) -> bool {
    trigger.mode == TriggerMode::DamageDoneOnce
        && trigger.batched
        && trigger.damage_kind == DamageKindFilter::CombatOnly
        && trigger.valid_target == Some(TargetFilter::Player)
        && trigger.damage_amount.is_none()
        && matches!(
            &trigger.valid_source,
            Some(TargetFilter::Typed(source))
                if source.type_filters == [crate::types::ability::TypeFilter::Creature]
                    && source.controller == Some(ControllerRef::You)
                    && source.properties.is_empty()
        )
}

/// CR 510.2 + CR 603.2: Source-filtered observers whose source is not the
/// trigger source itself listen on the aggregate `CombatDamageDealtToPlayer`
/// event. Self/no-source creature triggers already fire on per-source
/// `DamageDealt` events emitted during the combat damage step; matching them
/// again on the aggregate event double-fires.
pub(super) fn listens_on_aggregate_combat_damage_done(trigger: &TriggerDefinition) -> bool {
    is_whole_step_player_combat_damage(trigger)
        || (trigger.mode == TriggerMode::DamageDone
            && matches!(
                trigger.valid_source,
                Some(ref filter) if !matches!(filter, TargetFilter::SelfRef)
            ))
}

fn matching_combat_damage_to_player_sources(
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
    player_id: PlayerId,
    source_amounts: &[(ObjectId, u32)],
    source_incarnations: &[ObjectIncarnationRef],
) -> Vec<(ObjectId, u32)> {
    if trigger.damage_kind == DamageKindFilter::NoncombatOnly {
        return Vec::new();
    }
    if let Some(ref vt) = trigger.valid_target {
        // CR 120.3 + CR 102.2: a type-bearing recipient filter ("to a
        // creature/permanent/planeswalker") names an OBJECT recipient and can
        // never match combat damage dealt to a *player*. The aggregate path
        // delivers combat-damage-to-a-player for non-SelfRef listeners (the
        // per-event DamageDealt/Player arm is short-circuited for them at the
        // `listens_on_aggregate_combat_damage_done` check in `match_damage_done`),
        // so without this guard every non-SelfRef object-recipient trigger (e.g.
        // Greven il-Vec, Giant's Skewer) would mis-fire on combat damage to a
        // player via `player_matches_filter`'s `_ => true` fallthrough. Uses the
        // same `damage_recipient_filter_can_match_player` predicate as the
        // per-event Player arm, so mixed recipients like "a player or
        // planeswalker" still pass through their player-scope leg.
        if !damage_recipient_filter_can_match_player(vt) {
            return Vec::new();
        }
        if !player_matches_filter(vt, state, player_id, source_context) {
            return Vec::new();
        }
    }
    let recipient = TargetRef::Player(player_id);
    source_amounts
        .iter()
        .filter(|(src, amt)| {
            if let Some(t) = trigger.damage_amount {
                if !t.comparator.evaluate(*amt as i32, t.threshold as i32) {
                    return false;
                }
            }
            valid_damage_source_matches(
                trigger,
                state,
                DamageEventSource {
                    source_id: *src,
                    source_incarnation: combat_source_incarnation(source_incarnations, *src),
                    target: &recipient,
                    amount: *amt,
                    is_combat: true,
                },
                source_context,
            )
        })
        .copied()
        .collect()
}

/// CR 120.2a + CR 120.2b: damage events are classified as combat damage or
/// damage dealt by a spell/ability effect; trigger filters may require either
/// class or accept both.
fn damage_kind_matches(filter: DamageKindFilter, is_combat: bool) -> bool {
    match filter {
        DamageKindFilter::Any => true,
        DamageKindFilter::CombatOnly => is_combat,
        DamageKindFilter::NoncombatOnly => !is_combat,
    }
}

/// CR 120.1 + CR 603.2c: an amount-qualified damage trigger evaluates the
/// amount carried by the individual triggering damage event. An amount past
/// i32::MAX reads as i32::MAX.
fn damage_amount_matches(trigger: &TriggerDefinition, amount: u32) -> bool {
    trigger.damage_amount.is_none_or(|t| {
        t.comparator.evaluate(
            crate::game::arithmetic::u32_to_i32_saturating(amount),
            crate::game::arithmetic::u32_to_i32_saturating(t.threshold),
        )
    })
}

pub(super) fn match_damage_done(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if is_whole_step_player_combat_damage(trigger) {
        return matches!(event, GameEvent::CombatDamageDealtToPlayer { .. })
            && matching_damage_done_once_by_controller_event(
                event,
                trigger,
                source_context,
                state,
            )
            .is_some();
    }
    if let GameEvent::DamageDealt {
        source_id: dmg_source,
        source_incarnation,
        target,
        is_combat,
        amount,
        ..
    } = event
    {
        if *is_combat
            && matches!(target, TargetRef::Player(_))
            && listens_on_aggregate_combat_damage_done(trigger)
        {
            return false;
        }
        // CR 603.2 + CR 120.1: the source qualifier describes this damage
        // event's source.
        let damage = DamageEventSource {
            source_id: *dmg_source,
            source_incarnation: *source_incarnation,
            target,
            amount: *amount,
            is_combat: *is_combat,
        };
        if !valid_damage_source_matches(trigger, state, damage, source_context) {
            return false;
        }
        // CR 120.2a + CR 120.2b: Check damage kind filter
        // (combat/noncombat/any).
        if !damage_kind_matches(trigger.damage_kind, *is_combat) {
            return false;
        }
        // CR 603.2 + CR 120.1: Optional per-event damage-amount threshold
        // ("…deals 5 or more damage to a player"). When set, only damage events
        // whose amount satisfies the comparator vs the threshold fire the
        // trigger. CR 120.1 events carry a single nonnegative amount, so the
        // u32→i32 widening here cannot truncate.
        if !damage_amount_matches(trigger, *amount) {
            return false;
        }
        // Check valid_target for damage target filtering (e.g. "to an opponent")
        if let Some(ref vt) = trigger.valid_target {
            match target {
                TargetRef::Player(pid) => {
                    // CR 120.3 + CR 102.2: a *type-bearing* recipient filter ("to a
                    // creature/permanent/planeswalker") names an OBJECT recipient and
                    // can never be satisfied by damage dealt to a player. Only
                    // player-scope filters (Player / Controller / controller-only
                    // Typed, i.e. "to a player / to an opponent / to you") may match a
                    // player recipient. Without this, a trigger carrying
                    // Typed([Creature], controller:None) would fire on combat damage to
                    // a player, because `player_matches_filter` falls through to
                    // `_ => true` for a controller-less Typed filter. Uses
                    // `damage_recipient_filter_can_match_player` (the player-arm dual
                    // of the Object arm's `is_player_scope_damage_filter`), which still
                    // admits mixed recipients like "a player or planeswalker" through
                    // their player-scope leg. This per-event arm is reached by SelfRef
                    // damage triggers (non-aggregate listeners); non-SelfRef listeners
                    // reach players only via the aggregate path guarded in
                    // `matching_combat_damage_to_player_sources`. (Strax's "deals
                    // damage to a creature", Typed([Creature]), is rejected here.)
                    if !damage_recipient_filter_can_match_player(vt) {
                        return false;
                    }
                    if !player_matches_filter(vt, state, *pid, source_context) {
                        return false;
                    }
                }
                TargetRef::Object(oid) => {
                    // CR 120.3 + CR 102.2: "deals [combat] damage to a player /
                    // to an opponent" names a *player* recipient — an opponent is
                    // by definition a player. The parser encodes "an opponent" as
                    // a controller-only `Typed` scope (empty type_filters and
                    // properties), the same player-scope convention
                    // `player_matches_filter` honors. Damage dealt to an *object*
                    // an opponent controls is not "damage to an opponent", so a
                    // player-scope `valid_target` must reject every object
                    // recipient — otherwise e.g. Coastal Piracy mis-fires on
                    // combat damage to the opponent's creatures.
                    if is_player_scope_damage_filter(vt) {
                        return false;
                    }
                    if !target_filter_matches_object(state, *oid, vt, source_context) {
                        return false;
                    }
                }
            }
        }
        true
    } else if let GameEvent::CombatDamageDealtToPlayer {
        player_id,
        source_amounts,
        source_incarnations,
        ..
    } = event
    {
        if !listens_on_aggregate_combat_damage_done(trigger) {
            return false;
        }
        !matching_combat_damage_to_player_sources(
            trigger,
            source_context,
            state,
            *player_id,
            source_amounts,
            source_incarnations,
        )
        .is_empty()
    } else {
        false
    }
}

/// CR 510.2 + CR 603.2: `DamageDone` triggers on equipment (and other
/// observers) listen for per-source combat damage via the aggregate
/// `CombatDamageDealtToPlayer` event. Expand matching sources into synthetic
/// `DamageDealt` events so downstream `EventContextAmount` and intervening-if
/// checks see the per-source amount.
pub(super) fn matching_damage_done_events(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> Vec<GameEvent> {
    if !listens_on_aggregate_combat_damage_done(trigger)
        || is_whole_step_player_combat_damage(trigger)
    {
        return Vec::new();
    }

    let GameEvent::CombatDamageDealtToPlayer {
        player_id,
        source_amounts,
        source_incarnations,
        ..
    } = event
    else {
        return Vec::new();
    };

    matching_combat_damage_to_player_sources(
        trigger,
        source_context,
        state,
        *player_id,
        source_amounts,
        source_incarnations,
    )
    .into_iter()
    .map(|(src, amt)| GameEvent::DamageDealt {
        damage_batch_id: Default::default(),
        source_id: src,
        target: TargetRef::Player(*player_id),
        amount: amt,
        is_combat: true,
        excess: 0,
        // CR 400.7: the source as it dealt the damage, not a later object
        // at the same id.
        source_incarnation: combat_source_incarnation(source_incarnations, src),
        target_incarnation: None,
    })
    .collect()
}

pub(super) fn match_damage_done_once_by_controller(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    match event {
        GameEvent::CombatDamageDealtToPlayer {
            player_id,
            source_amounts,
            source_incarnations,
            ..
        } => {
            if !damage_kind_matches(trigger.damage_kind, true) {
                return false;
            }
            matching_combat_damage_once_by_controller_sources(
                trigger,
                source_context,
                state,
                *player_id,
                source_amounts,
                source_incarnations,
            )
            .next()
            .is_some()
        }
        // CR 120.1 + CR 603.2c: Unqualified "deal damage" controller-batch
        // triggers (Malcolm, Keen-Eyed Navigator) can fire from noncombat
        // `DamageDealt` events as well as combat aggregates.
        GameEvent::DamageDealt {
            source_id: damage_source,
            source_incarnation,
            target: target @ TargetRef::Player(player_id),
            amount,
            is_combat,
            ..
        } => {
            let damage = DamageEventSource {
                source_id: *damage_source,
                source_incarnation: *source_incarnation,
                target,
                amount: *amount,
                is_combat: *is_combat,
            };
            !(*is_combat
                || !damage_kind_matches(trigger.damage_kind, *is_combat)
                || !damage_amount_matches(trigger, *amount)
                || !valid_damage_done_once_player_target(
                    trigger,
                    state,
                    *player_id,
                    source_context,
                )
                || !damage_done_once_source_matches(trigger, state, damage, source_context))
        }
        _ => false,
    }
}

/// CR 120.1 + CR 603.2c: a player-recipient damage trigger must match its
/// target filter against the player dealt the triggering damage.
fn valid_damage_done_once_player_target(
    trigger: &TriggerDefinition,
    state: &GameState,
    player_id: PlayerId,
    source_context: &TriggerSourceContext,
) -> bool {
    if let Some(ref vt) = trigger.valid_target {
        if !damage_recipient_filter_can_match_player(vt) {
            return false;
        }
    }
    valid_player_matches(trigger, state, player_id, source_context)
}

/// CR 120.1 + CR 603.2c: a controller-batched damage trigger admits only a
/// source that satisfies its source filter for the triggering event.
fn damage_done_once_source_matches(
    trigger: &TriggerDefinition,
    state: &GameState,
    damage: DamageEventSource<'_>,
    source_context: &TriggerSourceContext,
) -> bool {
    if let Some(filter) = &trigger.valid_source {
        (!super::filter::filter_denotes_battlefield_permanent(filter)
            || damage_source_was_on_battlefield(state, damage))
            && damage_event_source_matches(state, filter, damage, source_context)
    } else {
        damage.source_id == source_event_subject_id(source_context)
    }
}

/// CR 109.2 + CR 608.2h: whether the damage source was a permanent when it dealt
/// the damage. A card whose ability deals damage from another zone ("When you
/// cycle this card") was not; a permanent sacrificed to pay for it was.
fn damage_source_was_on_battlefield(state: &GameState, damage: DamageEventSource<'_>) -> bool {
    super::filter::damage_record_for_event(
        state,
        damage.source_id,
        damage.source_incarnation,
        damage.target,
        damage.amount,
        damage.is_combat,
    )
    .is_none_or(|record| record.source_zone == Zone::Battlefield)
}

/// CR 120.1 + CR 603.2c: filters the aggregate combat event to the sources
/// that actually caused this controller-batched trigger to trigger.
fn matching_combat_damage_once_by_controller_sources<'a>(
    trigger: &'a TriggerDefinition,
    source_context: &'a TriggerSourceContext,
    state: &'a GameState,
    player_id: PlayerId,
    source_amounts: &'a [(ObjectId, u32)],
    source_incarnations: &'a [ObjectIncarnationRef],
) -> impl Iterator<Item = (ObjectId, u32)> + 'a {
    let player_matches =
        valid_damage_done_once_player_target(trigger, state, player_id, source_context);
    let recipient = TargetRef::Player(player_id);
    source_amounts
        .iter()
        .copied()
        .filter(move |(source, amount)| {
            player_matches
                && damage_amount_matches(trigger, *amount)
                && damage_done_once_source_matches(
                    trigger,
                    state,
                    DamageEventSource {
                        source_id: *source,
                        source_incarnation: combat_source_incarnation(source_incarnations, *source),
                        target: &recipient,
                        amount: *amount,
                        is_combat: true,
                    },
                    source_context,
                )
        })
}

pub(super) fn matching_damage_done_once_by_controller_event(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> Option<GameEvent> {
    match event {
        // CR 603.2c + CR 608.2c: Preserve the single aggregate combat-damage
        // trigger event while narrowing its source set to the objects that
        // satisfied this trigger's source filter. Downstream "those creatures"
        // effects read this filtered event context.
        GameEvent::CombatDamageDealtToPlayer {
            player_id,
            source_amounts,
            source_incarnations,
            ..
        } => {
            if !damage_kind_matches(trigger.damage_kind, true) {
                return None;
            }
            // CR 120.1 + CR 510.2 + CR 608.2c: Filter to matching sources using
            // the step-local per-source amounts carried by the event (the
            // resolving ability reads its triggering-event context per the
            // function header above). This avoids summing
            // `damage_dealt_this_turn` which accumulates across combat damage
            // steps and would inflate the total on double-strike / extra-combat.
            let matching_sources: Vec<(ObjectId, u32)> =
                matching_combat_damage_once_by_controller_sources(
                    trigger,
                    source_context,
                    state,
                    *player_id,
                    source_amounts,
                    source_incarnations,
                )
                .collect();

            if matching_sources.is_empty() {
                None
            } else {
                let filtered_total: u32 = matching_sources.iter().map(|(_, amt)| amt).sum();
                // CR 400.7: keep the incarnations of the sources kept.
                let source_incarnations = source_incarnations
                    .iter()
                    .filter(|source| {
                        matching_sources
                            .iter()
                            .any(|(id, _)| *id == source.object_id)
                    })
                    .copied()
                    .collect();
                Some(GameEvent::CombatDamageDealtToPlayer {
                    player_id: *player_id,
                    source_amounts: matching_sources,
                    total_damage: filtered_total,
                    source_incarnations,
                })
            }
        }
        // CR 120.1 + CR 603.2c + CR 608.2c: Noncombat damage reaches this
        // one-or-more trigger family as per-damage `DamageDealt` events; combat
        // player damage is handled exclusively by the aggregate event above to
        // avoid firing once per source and once for the batch.
        GameEvent::DamageDealt {
            source_id: damage_source,
            source_incarnation,
            target: target @ TargetRef::Player(player_id),
            amount,
            is_combat,
            ..
        } => {
            let damage = DamageEventSource {
                source_id: *damage_source,
                source_incarnation: *source_incarnation,
                target,
                amount: *amount,
                is_combat: *is_combat,
            };
            if !is_combat
                && damage_kind_matches(trigger.damage_kind, *is_combat)
                && damage_amount_matches(trigger, *amount)
                && valid_damage_done_once_player_target(trigger, state, *player_id, source_context)
                && damage_done_once_source_matches(trigger, state, damage, source_context)
            {
                Some(event.clone())
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Per-controller buckets of `(source, amount)` pairs, in first-seen order.
type SourceAmountsByController = Vec<(Option<PlayerId>, Vec<(ObjectId, u32)>)>;

/// CR 603.2c + CR 102.3: "one or more <sources> an opponent controls" makes one
/// occurrence per opponent (Coveted Jewel ruling: "triggers for each of them").
/// Splits a controller-batched damage event into one event per source
/// controller, each keeping only that controller's sources, their summed
/// amount and their incarnations (CR 400.7). The controller is read through
/// `targeting::combat_damage_source_controller` (CR 510.2 + CR 603.10), the
/// authority resolution reads, so each split event names exactly one
/// "that opponent". Any other event is a single occurrence keyed by its
/// referent controller.
pub(super) fn split_damage_event_by_source_controller(
    state: &GameState,
    event: GameEvent,
) -> Vec<(Option<PlayerId>, GameEvent)> {
    let GameEvent::CombatDamageDealtToPlayer {
        player_id,
        source_amounts,
        source_incarnations,
        ..
    } = &event
    else {
        let controller = super::targeting::event_referent_controller(state, &event);
        return vec![(controller, event)];
    };
    let mut buckets: SourceAmountsByController = Vec::new();
    for &(source_id, amount) in source_amounts {
        let controller = super::targeting::combat_damage_source_controller(
            state,
            *player_id,
            source_incarnations,
            source_id,
            amount,
        );
        match buckets.iter_mut().find(|(key, _)| *key == controller) {
            Some((_, sources)) => sources.push((source_id, amount)),
            None => buckets.push((controller, vec![(source_id, amount)])),
        }
    }
    buckets
        .into_iter()
        .map(|(controller, sources)| {
            let total_damage = sources.iter().map(|(_, amount)| amount).sum();
            // CR 400.7: keep the incarnations of the sources kept.
            let source_incarnations = source_incarnations
                .iter()
                .filter(|source| sources.iter().any(|(id, _)| *id == source.object_id))
                .copied()
                .collect();
            (
                controller,
                GameEvent::CombatDamageDealtToPlayer {
                    player_id: *player_id,
                    source_amounts: sources,
                    total_damage,
                    source_incarnations,
                },
            )
        })
        .collect()
}

/// CR 601.2a vs CR 707.10: whether an event placed a spell on the stack by
/// *casting* it or by *copying* it. These are distinct game events — a copy
/// isn't cast — so copy-sensitive and cast-only triggers must be told apart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SpellOnStackClass {
    Cast,
    Copy,
}

// CR 601.2i + CR 707.10: spell-on-stack trigger. `SpellCast` fires only on a
// cast, `SpellCopy` only on a copy, and `SpellCastOrCopy` (Magecraft) on both.
pub(super) fn match_spell_cast(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    // Extract the (controller, spell object) tuple and the event class. Both
    // `SpellCast` and `SpellCopied` carry full stack characteristics for the
    // spell object, so the shared filter checks below work unchanged.
    let (controller, object_id, class) = match event {
        GameEvent::SpellCast {
            controller,
            object_id,
            ..
        } => (controller, object_id, SpellOnStackClass::Cast),
        GameEvent::SpellCopied {
            controller,
            object_id,
            ..
        } => (controller, object_id, SpellOnStackClass::Copy),
        _ => return false,
    };

    // CR 707.10: gate the event class against the trigger's mode.
    let accepts = match (&trigger.mode, class) {
        (TriggerMode::SpellCast, SpellOnStackClass::Cast)
        | (TriggerMode::SpellCopy, SpellOnStackClass::Copy)
        | (TriggerMode::SpellCastOrCopy, _) => true,
        // CR 601.1a + CR 701.18b: "play a card" includes casting a spell, but
        // not copying one (a copy is never cast — CR 707.10). `match_play_card`
        // routes SpellCast events here with a `PlayCard`-mode trigger.
        (TriggerMode::PlayCard, SpellOnStackClass::Cast) => true,
        (TriggerMode::PlayCard, SpellOnStackClass::Copy) => false,
        (TriggerMode::SpellCast, SpellOnStackClass::Copy)
        | (TriggerMode::SpellCopy, SpellOnStackClass::Cast) => false,
        // `match_spell_cast` is only registered for the three spell-on-stack
        // modes (plus `PlayCard` via `match_play_card`); any other mode
        // reaching here is a registry wiring bug.
        _ => false,
    };
    if !accepts {
        return false;
    }

    // CR 601.2a + CR 603.2: enforce the cast-origin discriminator BEFORE the
    // card/player filters so the cheap one-lookup zone-equality check
    // short-circuits before the expensive ControllerRef-resolving filters.
    // `class` is bound at the destructuring above. SpellCopied events
    // (CR 707.10) are copies, not casts — they carry no cast origin and are
    // rejected by any non-Any constraint.
    match (&trigger.spell_cast_origin, class) {
        (OriginConstraint::Any, _) => {}
        (_, SpellOnStackClass::Copy) => return false,
        (constraint, SpellOnStackClass::Cast) => {
            let Some(origin) = super::casting::spell_cast_origin(state, *object_id) else {
                // CR 601.2a: every cast has an origin; absence here is a
                // matcher data-flow bug. Fail-closed rather than fire
                // spuriously.
                return false;
            };
            let origin =
                super::casting::cast_origin_for_caster(state, *object_id, *controller, origin);
            if !constraint.matches_cast_origin(origin) {
                return false;
            }
        }
    }

    // CR 108.3 + CR 601.2a: Bind ownership qualifiers to the caster named by the
    // event before comparing the spell's owner.
    let valid_card = trigger.valid_card.as_ref().map(|filter| match class {
        SpellOnStackClass::Cast => {
            Cow::Owned(bind_triggering_player_controller(filter, *controller))
        }
        SpellOnStackClass::Copy => Cow::Borrowed(filter),
    });
    if valid_card.as_deref().is_some_and(|filter| {
        !target_filter_matches_object(state, *object_id, filter, source_context)
    }) {
        return false;
    }
    // CR 115.9a / CR 115.9c: a single target, counted as the requirement says.
    if let Some(count) = valid_card
        .as_deref()
        .and_then(super::filter::single_target_count)
    {
        let targets = state
            .stack
            .iter()
            .find(|e| e.id == *object_id)
            .and_then(|e| e.ability())
            .map(super::ability_utils::declared_targets_in_chain)
            .unwrap_or_default();
        if !count.admits(&targets) {
            return false;
        }
    }
    valid_player_matches(trigger, state, *controller, source_context)
}

// CR 508.1a + CR 603.2: Attacks trigger fires when a creature is declared as an attacker.
pub(super) fn match_attacks(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    !matching_attack_events(event, trigger, source_context, state).is_empty()
}

/// CR 701.43a + CR 701.43d: Matches a permanent being exerted. The linked
/// "when you do" trigger (CR 701.43d, CR 607.2h) is self-referential - its
/// `valid_card` is `SelfRef`, so only its own source being exerted matches. A
/// "whenever you exert a creature" observer carries a creature `valid_card` and
/// `valid_target: Controller`, matching any creature exerted by the trigger's
/// controller ("you" is the player who chose to exert, `CreatureExerted.player`).
pub(super) fn match_exerted(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::CreatureExerted {
        object_id,
        player,
        origin,
        ..
    } = event
    else {
        return false;
    };
    if !valid_card_matches(trigger, state, *object_id, source_context) {
        return false;
    }
    match trigger.valid_target {
        // CR 701.43d + CR 607.2h: the attack-linked "when you do" trigger names
        // no exerting player (an observer always does), and refers only to the
        // exert paid as its own optional attack cost, never to one paid as part
        // of an activated ability's cost on the same permanent.
        None => *origin == ExertOrigin::AttackCost,
        // A "whenever you exert" observer reads the saved actor; a legacy event
        // that never recorded one matches no actor filter.
        Some(_) => player
            .is_some_and(|player| valid_player_matches(trigger, state, player, source_context)),
    }
}

/// CR 607.2h + CR 702.154b: Enlist's linked "when you do" trigger fires only
/// for the enlist cost paid for that same attacking source.
pub(super) fn match_enlisted(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    matches!(event, GameEvent::CreatureEnlisted { attacker, .. } if *attacker == source_id)
}

/// CR 603.2 + CR 603.3b: "Whenever [cause] causes a triggered ability [of that
/// creature] to trigger" (Firebender Ascension, Aboleth Spawn, Strict Proctor).
/// The subjects come only from the event's `causes` record (charter D2/D4): it
/// never re-evaluates the observed trigger's filters. CR 603.2c: one
/// `AbilityTriggered` occurrence triggers the observer at most once.
pub(super) fn match_ability_triggered(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let TriggerMode::AbilityTriggered { cause, source } = &trigger.mode else {
        return false;
    };
    let GameEvent::AbilityTriggered {
        source_id,
        origin,
        causes,
        ..
    } = event
    else {
        return false;
    };
    let controller = source_context.lki.controller;
    // CR 603.10: a subject that has left since (a creature that entered and
    // died) is read with look-back through the observer's own `valid_card`.
    let mut subjects = causes
        .iter()
        .filter(|cause_event| {
            // The observer stands in for the doubler as the cause predicate's
            // own object ("another permanent entering" excludes it).
            super::triggers::trigger_cause_matches(
                state,
                cause,
                Some(cause_event),
                controller,
                source_event_subject_id(source_context),
            )
        })
        .flat_map(|cause_event| cause_subjects(cause, cause_event))
        .filter(|subject| valid_card_matches_with_lki(trigger, state, *subject, source_context));
    match source {
        // "a triggered ability of that creature": the ability is the causing
        // object's own (CR 603.7: a delayed triggered ability is not an ability
        // its source has, the same reading `doubler_applies` uses for CR 603.2d).
        CausedAbilitySource::CausingObject => {
            *origin == TriggeredAbilityOrigin::SourceAbility
                && subjects.any(|subject| subject == *source_id)
        }
        CausedAbilitySource::Any => subjects.next().is_some(),
    }
}

/// CR 508.1a + CR 603.6a: the cause subjects one recorded cause event names
/// for `cause`: the declared attackers of an attack declaration, or the
/// entering object of a battlefield entry. Every other cause names no subject
/// (no printed observer uses it; fail closed).
fn cause_subjects(cause: &TriggerCause, event: &GameEvent) -> Vec<ObjectId> {
    match cause {
        TriggerCause::CreatureAttacking => match event {
            GameEvent::AttackersDeclared { attacker_ids, .. } => attacker_ids.clone(),
            _ => Vec::new(),
        },
        TriggerCause::EntersBattlefield { .. } => match event {
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Battlefield,
                ..
            } => vec![*object_id],
            _ => Vec::new(),
        },
        TriggerCause::Any
        | TriggerCause::CreatureDying
        | TriggerCause::ControlledCreature { .. }
        | TriggerCause::ControllerCastOrCopiedSpell { .. }
        | TriggerCause::RoomEntered
        | TriggerCause::PlayerAction { .. }
        | TriggerCause::TurnedFaceUp
        | TriggerCause::BattlefieldTransition { .. } => Vec::new(),
    }
}

/// CR 603.2c + CR 508.3a: one firing of an `Attacks` trigger. `context` is the
/// firing's narrowed resolution context (today's `matching_attack_events`
/// element); `admitted` is one `AttackersDeclared` naming every attacker this
/// firing's own admission accepted (charter D4), which differs from `context`
/// only in the per-defending-player branches, where the context names the
/// first qualifying attacker.
pub(super) struct AttackFiring {
    pub(super) context: GameEvent,
    pub(super) admitted: GameEvent,
}

pub(super) fn matching_attack_events(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> Vec<GameEvent> {
    attack_firings(event, trigger, source_context, state)
        .into_iter()
        .map(|firing| firing.context)
        .collect()
}

/// CR 508.3e + CR 603.2c: a player-led attack head that names the set of the
/// controller's opponents ("Whenever a player attacks one or more of your
/// opponents", Jolene, the Plunder Queen). It fires once per attacking player
/// however many of those opponents that player attacks.
pub(super) fn player_led_attack_names_opponent_set(trigger: &TriggerDefinition) -> bool {
    trigger.batched
        && trigger.valid_target == Some(TargetFilter::Opponent)
        && trigger
            .valid_source
            .as_ref()
            .is_some_and(TargetFilter::is_player_scope)
}

/// CR 603.2c + CR 508.3a + CR 508.3b + CR 508.3d: the firings one attack
/// declaration produces for an `Attacks` trigger, each with its narrowed
/// context and its admitted attacker set (the cause record, charter D4). The
/// single authority behind [`matching_attack_events`].
pub(super) fn attack_firings(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> Vec<AttackFiring> {
    let GameEvent::AttackersDeclared {
        attacker_ids,
        defending_player,
        attacks,
        declaration_records,
        ..
    } = event
    else {
        return Vec::new();
    };
    let attack_target_of = |id: ObjectId| {
        attacks
            .iter()
            .find_map(|(attacker_id, target)| (*attacker_id == id).then_some(*target))
            .unwrap_or(crate::game::combat::AttackTarget::Player(*defending_player))
    };
    let matches_declaration_ordinal = |id| {
        trigger.attack_declaration_ordinal.is_none_or(|ordinal| {
            let source = source_context.identity.reference;
            let incarnation = if source.object_id == id {
                Some(source.incarnation)
            } else {
                state.objects.get(&id).map(|object| object.incarnation)
            };
            declaration_records.iter().any(|record| {
                record.object_id == id
                    && record.incarnation == incarnation
                    && record.ordinal_this_turn == Some(ordinal)
            })
        })
    };
    let player_scope = trigger
        .valid_source
        .as_ref()
        .filter(|filter| filter.is_player_scope());
    let names_opponent_set = player_led_attack_names_opponent_set(trigger);
    if let Some(filter) = player_scope.filter(|_| !trigger.batched || names_opponent_set) {
        use crate::types::triggers::AttackTargetFilter;

        // CR 508.3d + CR 508.3e + CR 805.10b: a combined declaration can contain
        // multiple actors. A named defending player adds a second grouping
        // axis. Keep the full admitted set for each actor's event conditions.
        // An opponent set adds no defender axis.
        let binds_defender = !names_opponent_set
            && (combat_filter(trigger).is_some()
                || matches!(
                    trigger.attack_target_filter,
                    Some(
                        AttackTargetFilter::Player
                            | AttackTargetFilter::Monarch
                            | AttackTargetFilter::PlayerOrPlaneswalker
                    )
                ));
        let mut groups = indexmap::IndexMap::new();
        for &id in attacker_ids {
            let Some(actor) =
                super::targeting::attack_declaration_controller(state, declaration_records, id)
            else {
                continue;
            };
            let target = attack_target_of(id);
            if !matches_declaration_ordinal(id)
                || !player_matches_filter(filter, state, actor, source_context)
                || !attack_target_matches(trigger, state, target, *defending_player, source_context)
            {
                continue;
            }
            let defender =
                super::combat::defending_player_for_target_or(state, target, *defending_player);
            let key = (actor, binds_defender.then_some(defender));
            groups
                .entry(key)
                .or_insert_with(|| (defender, Vec::new()))
                .1
                .push((id, target));
        }
        return groups
            .into_values()
            .map(|(defending_player, attacks)| {
                let attacker_ids: Vec<_> = attacks.iter().map(|&(id, _)| id).collect();
                let context = GameEvent::AttackersDeclared {
                    declaration_records: super::triggers::declaration_records_for_attackers(
                        event,
                        &attacker_ids,
                    ),
                    attacker_ids,
                    defending_player,
                    attacks,
                };
                AttackFiring {
                    admitted: context.clone(),
                    context,
                }
            })
            .collect();
    }
    if let Some(filter) = player_scope {
        // CR 508.3d + CR 508.5a: "[player] attacks [opponent]" triggers
        // once per attacked defending player, not once per attacking
        // creature, while still carrying a single defending-player context.
        let Some(attacking_player) = attacker_ids
            .iter()
            .find_map(|id| state.objects.get(id).map(|o| o.controller))
        else {
            return Vec::new();
        };
        if !player_matches_filter(filter, state, attacking_player, source_context) {
            return Vec::new();
        }
    }
    // CR 508.3b: "Whenever [player] is attacked" triggers once per
    // attacked player, not once per attacking creature. Deduplicate when
    // the trigger has valid_target set but no valid_card/valid_source
    // (the player-is-attacked pattern).
    let dedup_by_player = player_scope.is_some()
        || (trigger.valid_target.is_some()
            && trigger.valid_card.is_none()
            && trigger.valid_source.is_none());
    // Every attacker this trigger admits, with its target and the defending
    // player its firing is grouped under. The player-scope branch filters
    // only the attack target (its subject is the attacking player).
    let accepted: Vec<(ObjectId, crate::game::combat::AttackTarget, PlayerId)> = attacker_ids
        .iter()
        .filter_map(|id| {
            if !matches_declaration_ordinal(*id)
                || (player_scope.is_none()
                    && !attack_declaration_attacker_matches(trigger, state, *id, source_context))
            {
                return None;
            }
            let target = attack_target_of(*id);
            if !attack_target_matches(trigger, state, target, *defending_player, source_context) {
                return None;
            }
            let event_defending_player = crate::game::combat::defending_player_for_target_or(
                state,
                target,
                *defending_player,
            );
            Some((*id, target, event_defending_player))
        })
        .collect();
    let narrowed = |id: ObjectId, target, event_defending_player| GameEvent::AttackersDeclared {
        attacker_ids: vec![id],
        defending_player: event_defending_player,
        attacks: vec![(id, target)],
        // The trigger source is narrowed to this attacker, but event-scoped
        // conditions such as Pack Tactics still refer to the full
        // declaration batch; `attacker_ids` remains the per-trigger source
        // identity.
        declaration_records: declaration_records.clone(),
    };
    if !dedup_by_player {
        return accepted
            .into_iter()
            .map(|(id, target, event_defending_player)| {
                let context = narrowed(id, target, event_defending_player);
                AttackFiring {
                    admitted: context.clone(),
                    context,
                }
            })
            .collect();
    }
    let mut seen_defending_players: Vec<PlayerId> = Vec::new();
    accepted
        .iter()
        .filter_map(|&(id, target, event_defending_player)| {
            if seen_defending_players.contains(&event_defending_player) {
                return None;
            }
            seen_defending_players.push(event_defending_player);
            // CR 508.3d + CR 603.2c: the firing for this attacked player is
            // caused by every admitted attacker grouped under it.
            let group: Vec<_> = accepted
                .iter()
                .filter(|(_, _, player)| *player == event_defending_player)
                .map(|(attacker, attack_target, _)| (*attacker, *attack_target))
                .collect();
            let group_ids: Vec<ObjectId> = group.iter().map(|(attacker, _)| *attacker).collect();
            Some(AttackFiring {
                context: narrowed(id, target, event_defending_player),
                admitted: GameEvent::AttackersDeclared {
                    declaration_records: super::triggers::declaration_records_for_attackers(
                        event, &group_ids,
                    ),
                    attacker_ids: group_ids,
                    defending_player: event_defending_player,
                    attacks: group,
                },
            })
        })
        .collect()
}

/// CR 508.1 + CR 508.3b + CR 508.3d: whether one declared attacker satisfies
/// the trigger's attacker-side filter. A `valid_target`-only trigger
/// ("Whenever [player] is attacked") filters on the ATTACK TARGET instead, so
/// every declared attacker matches here and `attack_target_matches` supplies
/// the restriction.
fn attack_declaration_attacker_matches(
    trigger: &TriggerDefinition,
    state: &GameState,
    id: ObjectId,
    source_context: &TriggerSourceContext,
) -> bool {
    if trigger.valid_card.is_some() {
        valid_card_matches(trigger, state, id, source_context)
    } else if trigger.valid_source.is_some() {
        valid_source_matches(trigger, state, id, source_context)
    } else if trigger.valid_target.is_some() {
        true
    } else {
        id == source_event_subject_id(source_context)
    }
}

/// CR 508.3a + CR 603.2: whether declaring `attacker` as attacking `target`
/// would match `trigger`, an attack trigger on the functioning `source` — the
/// per-attacker checks [`matching_attack_events`] applies to each declared
/// attacker (its attacker-side filter, then its attack-target restriction such
/// as "attacks a player"), for a caller weighing an attack before it is
/// declared. A player-scope subject ("whenever you attack", CR 508.3d) or the
/// "whenever [player] is attacked" shape — a `valid_target` with no
/// attacker-side filter, CR 508.3b — answers once per declaration rather than
/// per attacker, so such a trigger answers false. A `valid_target` beside an
/// attacker-side filter ("whenever this creature attacks the player with the
/// most life") is checked per attacker like any other.
/// A declaration ordinal is checked against this attacker's next declaration.
pub fn attack_trigger_matches_attack(
    state: &GameState,
    source: &crate::game::game_object::GameObject,
    trigger: &TriggerDefinition,
    attacker: ObjectId,
    target: crate::game::combat::AttackTarget,
) -> bool {
    if trigger
        .valid_source
        .as_ref()
        .is_some_and(|filter| filter.is_player_scope())
        || (trigger.valid_target.is_some()
            && trigger.valid_card.is_none()
            && trigger.valid_source.is_none())
    {
        return false;
    }
    let Some(defending_player) = crate::game::combat::defending_player_for_target(state, target)
    else {
        return false;
    };
    let source_context = super::triggers::trigger_source_context_for_latch(state, source);
    trigger.attack_declaration_ordinal.is_none_or(|ordinal| {
        state.objects.get(&attacker).is_some_and(|object| {
            super::combat::next_attack_declaration_ordinal(state, object) == ordinal
        })
    }) && attack_declaration_attacker_matches(trigger, state, attacker, &source_context)
        && attack_target_matches(trigger, state, target, defending_player, &source_context)
}

/// CR 508.1b + CR 603.2c: expand a declaration into one occurrence per
/// qualifying destination named by the trigger. For "attack one of your
/// opponents or a planeswalker they control", a planeswalker is its own
/// destination. Its controller determines whether the attack qualifies.
/// Player-only heads group by attacked player, which also supplies the
/// "defending player" referent (CR 508.5a). Each occurrence carries the
/// corresponding attacker set for "those creatures".
/// The player-subject branch of [`matching_attack_events`] already narrows
/// one context per attacked player, so reuse it here.
pub(super) fn matching_attack_events_by_destination(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> Vec<GameEvent> {
    let GameEvent::AttackersDeclared {
        attacker_ids,
        defending_player,
        attacks,
        ..
    } = event
    else {
        return Vec::new();
    };
    if trigger
        .valid_source
        .as_ref()
        .is_some_and(|filter| filter.is_player_scope())
    {
        return matching_attack_events(event, trigger, source_context, state);
    }
    use crate::game::combat::AttackTarget;
    use crate::types::triggers::AttackTargetFilter;

    let groups_by_destination =
        trigger.attack_target_filter == Some(AttackTargetFilter::PlayerOrPlaneswalker);
    let mut groups: Vec<(AttackTarget, Vec<(ObjectId, AttackTarget)>)> = Vec::new();
    for id in attacker_ids {
        if !attack_declaration_attacker_matches(trigger, state, *id, source_context) {
            continue;
        }
        let target = attacks
            .iter()
            .find_map(|(attacker_id, target)| (*attacker_id == *id).then_some(*target))
            .unwrap_or(AttackTarget::Player(*defending_player));
        if !attack_target_matches(trigger, state, target, *defending_player, source_context) {
            continue;
        }
        let destination = if groups_by_destination {
            target
        } else {
            AttackTarget::Player(crate::game::combat::defending_player_for_target_or(
                state,
                target,
                *defending_player,
            ))
        };
        match groups.iter_mut().find(|(key, _)| *key == destination) {
            Some((_, members)) => members.push((*id, target)),
            None => groups.push((destination, vec![(*id, target)])),
        }
    }
    groups
        .into_iter()
        .map(|(destination, members)| {
            let attacker_ids: Vec<ObjectId> = members.iter().map(|(id, _)| *id).collect();
            GameEvent::AttackersDeclared {
                declaration_records: super::triggers::declaration_records_for_attackers(
                    event,
                    &attacker_ids,
                ),
                attacker_ids,
                defending_player: crate::game::combat::defending_player_for_target_or(
                    state,
                    destination,
                    *defending_player,
                ),
                attacks: members,
            }
        })
        .collect()
}

fn attack_target_matches(
    trigger: &TriggerDefinition,
    state: &GameState,
    target: crate::game::combat::AttackTarget,
    fallback_defending_player: PlayerId,
    source_context: &TriggerSourceContext,
) -> bool {
    if let Some(filter) = trigger.attack_target_filter.as_ref() {
        if !attack_target_type_matches(target, filter) {
            return false;
        }
        // CR 726.1: "attacks the monarch" additionally requires the defending
        // player to currently hold the monarch designation. The monarch is a
        // dynamic single-player identity, so it cannot be evaluated by the pure
        // type matcher above — it is checked here against `state.monarch`. If no
        // player is the monarch (CR 726.1), the trigger does not fire (The Spear
        // of Bashenga).
        if matches!(filter, crate::types::triggers::AttackTargetFilter::Monarch) {
            let defending_player = crate::game::combat::defending_player_for_target_or(
                state,
                target,
                fallback_defending_player,
            );
            if state.monarch != Some(defending_player) {
                return false;
            }
        }
    }

    if trigger.valid_target.is_some() {
        let defending_player = crate::game::combat::defending_player_for_target_or(
            state,
            target,
            fallback_defending_player,
        );
        valid_player_matches(trigger, state, defending_player, source_context)
    } else {
        true
    }
}

pub(super) fn attack_target_type_matches(
    target: crate::game::combat::AttackTarget,
    filter: &crate::types::triggers::AttackTargetFilter,
) -> bool {
    matches!(
        (filter, target),
        (
            crate::types::triggers::AttackTargetFilter::Player,
            crate::game::combat::AttackTarget::Player(_)
        ) | (
            crate::types::triggers::AttackTargetFilter::Planeswalker { subtype: None },
            crate::game::combat::AttackTarget::Planeswalker(_)
        ) | (
            crate::types::triggers::AttackTargetFilter::PlayerOrPlaneswalker,
            crate::game::combat::AttackTarget::Player(_)
                | crate::game::combat::AttackTarget::Planeswalker(_)
        ) | (
            crate::types::triggers::AttackTargetFilter::Battle,
            crate::game::combat::AttackTarget::Battle(_)
        ) | (
            // CR 726.1: "attacks the monarch" is a Player-type attack; the
            // monarch-identity constraint is applied statefully in
            // `attack_target_matches` (The Spear of Bashenga).
            crate::types::triggers::AttackTargetFilter::Monarch,
            crate::game::combat::AttackTarget::Player(_)
        )
    )
}

/// Compound matcher for "Whenever ~ enters or attacks" — fires on either
/// a ZoneChanged-to-Battlefield event or an AttackersDeclared event for the source.
pub(super) fn match_enters_or_attacks(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    match event {
        GameEvent::ZoneChanged { to, .. } if *to == Zone::Battlefield => {
            match_changes_zone(event, trigger, source_context, state)
        }
        GameEvent::AttackersDeclared { .. } => match_attacks(event, trigger, source_context, state),
        _ => false,
    }
}

/// Compound matcher for "Whenever ~ attacks or blocks" — fires on either
/// an AttackersDeclared event or a BlockersDeclared event for the source.
pub(super) fn match_attacks_or_blocks(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    match event {
        GameEvent::AttackersDeclared { .. } => match_attacks(event, trigger, source_context, state),
        GameEvent::BlockersDeclared { .. } => match_blocks(event, trigger, source_context, state),
        _ => false,
    }
}

pub(super) fn match_attackers_declared(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    // CR 508.3d + CR 508.5a: "Whenever an opponent attacks you …"
    // (`AttackersDeclared` mode — Cunning Rhetoric, Lulu Stern Guardian) must
    // honor the attacking-player scope (`valid_source`) AND the defending-player
    // scope (`valid_target`): the trigger fires only when a scoped opponent
    // declares an attack against the trigger's controller. Delegate to the shared
    // `matching_attack_events`, which applies both scopes and the once-per-attack
    // -declaration dedup — the same authority `match_attacks` uses. Previously
    // this returned `true` for any `AttackersDeclared` event, so an opponent
    // attacking a *different* player (3+ player games) wrongly triggered it (#4736).
    !matching_attack_events(event, trigger, source_context, state).is_empty()
}

/// CR 509.3d: A genuine CR 509 blocker/attacker filter is always an *object*
/// filter, never `TargetFilter::Player`. `lower_trigger_ir` may surface
/// `TargetFilter::Player` into `valid_target` purely because the effect body
/// names a "target opponent"/"target player" (e.g. Goblin Cadets). Combat-side
/// filter checks must treat that spurious `Player` as "no filter present".
fn combat_filter(trigger: &TriggerDefinition) -> Option<&TargetFilter> {
    trigger
        .valid_target
        .as_ref()
        .filter(|f| !matches!(f, TargetFilter::Player))
}

pub(super) fn match_blocks(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    !matching_block_events(event, trigger, source_context, state).is_empty()
}

/// CR 509.1h + CR 509.3d: "Whenever ~ blocks or becomes blocked [by a <filter>]"
/// — the union of the blocker-side (`Blocks`) and attacker-side
/// (`BecomesBlocked`) matchers for the same firing event.
pub(super) fn match_blocks_or_becomes_blocked(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    !matching_blocks_or_becomes_blocked_events(event, trigger, source_context, state).is_empty()
}

pub(super) fn matching_blocks_or_becomes_blocked_events(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> Vec<GameEvent> {
    matching_block_events(event, trigger, source_context, state)
        .into_iter()
        .chain(matching_becomes_blocked_events(
            event,
            trigger,
            source_context,
            state,
        ))
        .collect()
}

pub(super) fn matching_block_events(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> Vec<GameEvent> {
    let source_id = source_event_subject_id(source_context);
    if let GameEvent::BlockersDeclared {
        assignments,
        blocker_incarnations,
    } = event
    {
        let attacker_filter = combat_filter(trigger);
        let mut emitted_blockers: Vec<ObjectId> = Vec::new();
        assignments
            .iter()
            .enumerate()
            .filter_map(|(assignment_index, (blocker, attacker))| {
                let blocker_matches = if trigger.valid_card.is_some() {
                    valid_card_matches(trigger, state, *blocker, source_context)
                } else {
                    *blocker == source_id
                };
                if !blocker_matches {
                    return None;
                }
                // CR 509.3b: "blocks a <filter> creature" — the attacker (the
                // creature being blocked) must satisfy the target-side qualifier.
                // `combat_filter` excludes a spurious `TargetFilter::Player`
                // surfaced by the effect-text lowering, which is never a real
                // CR 509 attacker filter.
                let attacker_matches = match attacker_filter {
                    Some(filter) => {
                        target_filter_matches_object(state, *attacker, filter, source_context)
                    }
                    None => true,
                };
                if !attacker_matches {
                    return None;
                }
                // CR 509.3a: bare blocking triggers once for each blocker,
                // even when that blocker is assigned multiple attackers.
                if attacker_filter.is_none() {
                    if emitted_blockers.contains(blocker) {
                        return None;
                    }
                    emitted_blockers.push(*blocker);
                }
                // CR 509.3b: qualified blocking retains each attacker binding.
                Some(GameEvent::BlockersDeclared {
                    assignments: vec![(*blocker, *attacker)],
                    blocker_incarnations: blocker_incarnations
                        .get(assignment_index)
                        .map(|incarnation| vec![*incarnation])
                        .unwrap_or_default(),
                })
            })
            .collect()
    } else {
        Vec::new()
    }
}

pub(super) fn match_blockers_declared(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    _source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    matches!(event, GameEvent::BlockersDeclared { .. })
}

pub(super) fn match_countered(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::SpellCountered {
        object_id,
        countered_by,
        countered_by_controller,
    } = event
    {
        // CR 701.6: Check the countered object against valid_card (type/name filter).
        if !valid_card_matches(trigger, state, *object_id, source_context) {
            return false;
        }
        // CR 109.5 + CR 701.6 + CR 603.2: "a spell or ability you control
        // counters a spell" gates on the countering spell/ability controller,
        // not just the source object's live controller.
        valid_source_controller_matches(
            trigger,
            state,
            *countered_by,
            *countered_by_controller,
            source_context,
        )
    } else {
        false
    }
}

pub(super) fn match_counter_added(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::CounterAdded {
        object_id,
        counter_type,
        count,
        actor,
        instruction_lead: _,
        zone,
        battlefield_incarnation: _,
    } = event
    {
        if !counter_event_subject_matches(trigger, state, *object_id, *zone, source_context) {
            return false;
        }
        // CR 603.2c: "whenever you put …" / "whenever an opponent puts …" gates
        // on the player who placed the counters. No-op when `valid_target` is
        // `None` (the passive "counters are put on ~" form, which every existing
        // counter-added card uses).
        if !valid_player_matches(trigger, state, *actor, source_context) {
            return false;
        }
        // CR 715.2b: Apply counter filter (type + optional threshold crossing).
        if let Some(ref filter) = trigger.counter_filter {
            if filter.counter_type != *counter_type {
                return false;
            }
            if let Some(threshold) = filter.threshold {
                let current = state
                    .objects
                    .get(object_id)
                    .and_then(|obj| {
                        obj.counters(Reader::Ability)
                            .get(&filter.counter_type)
                            .copied()
                    })
                    .unwrap_or(0);
                let previous = current.saturating_sub(*count);
                // Fire only when the threshold is crossed: previous < threshold <= current
                if !(previous < threshold && threshold <= current) {
                    return false;
                }
                // CR 702.155a: A Saga with read ahead can't have its chapter
                // abilities trigger the turn it entered the battlefield unless its
                // lore count equals that chapter's number exactly. Entering at
                // chapter N seeds N lore counters at once (0 -> N), which crosses
                // every threshold 1..N; suppress all but the exact-count chapter
                // on the enter-turn. After the enter-turn (one counter per turn)
                // current == threshold holds at each crossing, so the gate is inert.
                //
                // Scoped to Lore: CR 702.155a restricts only chapter abilities
                // (which trigger on lore counters). A Read-Ahead Saga with a
                // thresholded trigger on some other counter type must not be
                // suppressed on its enter turn.
                if threshold != current
                    && *counter_type == crate::types::counter::CounterType::Lore
                    && state.objects.get(object_id).is_some_and(|obj| {
                        obj.entered_battlefield_turn == Some(state.turn_number)
                            && obj.has_keyword(&crate::types::keywords::Keyword::ReadAhead)
                    })
                {
                    return false;
                }
            }
        }
        true
    } else {
        false
    }
}

/// CR 715.2e: "Whenever the final chapter ability of a Saga you control
/// triggers/resolves" (Historian's Boon, Narci, Fable Singer, Tom Bombadil).
///
/// The observed Saga is constrained by the trigger's ordinary `valid_card`
/// filter ("a Saga you control"), matched with last-known information: CR 715.4
/// sacrifices a Saga once its final chapter ability has left the stack, and a
/// chapter ability may remove the Saga itself (Fable of the Mirror-Breaker III),
/// so the permanent frequently no longer exists when this trigger is collected.
///
/// The two lifecycle points read different events because they ARE different
/// events (CR 603.2 vs CR 608.2):
///
/// * `Triggered` — chapter abilities have no event of their own. CR 715.2b
///   defines a chapter symbol as "When one or more lore counters are put onto
///   this Saga, if the number of lore counters on it was less than N and became
///   at least N, [effect]", so the trigger event is the same
///   `CounterAdded { Lore }` that `match_counter_added` consumes.
/// * `Resolved` — `SagaChapterAbilityResolved`, published by `stack.rs` only on
///   the path where a triggered ability genuinely finished resolving.
pub(super) fn match_saga_chapter_ability(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    // The registry only routes `FinalSagaChapterAbility` triggers here, but read
    // the lifecycle axis off the mode rather than assuming it.
    let TriggerMode::FinalSagaChapterAbility { lifecycle } = &trigger.mode else {
        return false;
    };

    match (lifecycle, event) {
        (
            AbilityLifecyclePoint::Resolved,
            GameEvent::SagaChapterAbilityResolved {
                saga,
                chapter: resolved_chapter,
                final_chapter,
                ..
            },
        ) => {
            // CR 400.7: match "a Saga you control" against the SOURCE
            // incarnation's own last-known characteristics, not against whatever
            // now occupies its storage id. The Saga is routinely gone by now —
            // CR 715.4 sacrifices it as soon as the final chapter ability leaves
            // the stack — and may have been replaced by a re-entered copy.
            let subject_matches = trigger.valid_card.as_ref().is_none_or(|filter| {
                super::filter::matches_target_filter_on_lki_snapshot(
                    state,
                    saga.identity.reference.object_id,
                    &saga.lki,
                    filter,
                    &super::filter::FilterContext::from_trigger_source(source_context),
                )
            });
            // CR 715.2e: the final chapter ability is the one whose chapter
            // symbol carries the Saga's final chapter number (CR 715.2d).
            subject_matches && resolved_chapter == final_chapter
        }
        (
            AbilityLifecyclePoint::Triggered,
            // CR 715.2b: the chapter ability's own trigger event. `actor` (who
            // placed the counter) is irrelevant — CR 715.3c's turn-based action
            // and any effect that adds lore both make chapter abilities trigger.
            GameEvent::CounterAdded {
                object_id,
                counter_type,
                count,
                ..
            },
        ) => {
            if *counter_type != crate::types::counter::CounterType::Lore {
                return false;
            }
            if !valid_card_matches_with_lki(trigger, state, *object_id, source_context) {
                return false;
            }
            // CR 715.2b: a chapter ability triggers when the lore count "was less
            // than N and became at least N". The same crossing arithmetic
            // `match_counter_added` performs for the Saga's own chapter triggers,
            // evaluated here against the observed Saga's final chapter number.
            let Some(saga) = state.objects.get(object_id) else {
                return false;
            };
            let current = saga
                .counters(Reader::Ability)
                .get(&crate::types::counter::CounterType::Lore)
                .copied()
                .unwrap_or(0);
            let previous = current.saturating_sub(*count);
            // A lore counter added to a Saga already past its final chapter
            // (proliferate before CR 715.4 sacrifices it) crosses nothing.
            saga.final_chapter_number()
                .is_some_and(|final_chapter| previous < final_chapter && final_chapter <= current)
        }
        _ => false,
    }
}

pub(super) fn match_evolved(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::Evolved { object_id } = event {
        valid_card_matches(trigger, state, *object_id, source_context)
    } else {
        false
    }
}

/// Un-card Gotcha (no CR entry): the "When you do" reflexive trigger fires on the
/// Gotcha ability's own source when its controller calls "Gotcha!".
pub(super) fn match_gotcha_said(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    matches!(event, GameEvent::GotchaSaid { source, .. } if source.reference == source_context.identity.reference)
}

/// Un-card touch (no CR entry): a player touched an object. `valid_card` names
/// the touched object ("this creature" → `SelfRef`), `valid_target` the
/// touching player ("a player").
pub(super) fn match_touched(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::ObjectTouched { player, object_id } = event else {
        return false;
    };
    valid_card_matches(trigger, state, *object_id, source_context)
        && valid_player_matches(trigger, state, *player, source_context)
}

/// CR 109.2 + CR 110.1 + CR 122.6: a counter trigger whose subject is a type
/// description without a zone ("a permanent you control") sees only counters
/// on a permanent, judged where the object was at the counter event (CR 603.10).
fn counter_event_subject_matches(
    trigger: &TriggerDefinition,
    state: &GameState,
    object_id: ObjectId,
    zone: Option<Zone>,
    source_context: &TriggerSourceContext,
) -> bool {
    // A `None` zone (an event serialized before the field) reads the live zone.
    let on_battlefield =
        zone.or_else(|| state.objects.get(&object_id).map(|o| o.zone)) == Some(Zone::Battlefield);
    let needs_battlefield = trigger
        .valid_card
        .as_ref()
        .is_some_and(super::filter::filter_denotes_battlefield_permanent);
    (on_battlefield || !needs_battlefield)
        && valid_card_matches(trigger, state, object_id, source_context)
}

pub(super) fn match_counter_removed(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::CounterRemoved {
        object_id,
        counter_type,
        zone,
        ..
    } = event
    {
        if !counter_event_subject_matches(trigger, state, *object_id, *zone, source_context) {
            return false;
        }
        // CR 310.12b + CR 715.2b-mirror: Apply counter filter (type + optional
        // "crossed zero" threshold). Used by the Siege victory trigger
        // "When the last defense counter is removed from this permanent".
        // A threshold of Some(0) means "fire only when the current count
        // dropped to 0" — i.e., the last counter was just removed.
        if let Some(ref filter) = trigger.counter_filter {
            if filter.counter_type != *counter_type {
                return false;
            }
            if let Some(threshold) = filter.threshold {
                // CR 603.10: a source matched in its departure window reads the
                // count it had when it last existed on the battlefield.
                let Some(current) = subject_counters_at_event_boundary(
                    state,
                    *object_id,
                    &filter.counter_type,
                    source_context,
                ) else {
                    return false;
                };
                if threshold == 0 {
                    // "Last counter removed" — fire only when post-removal count is 0.
                    if current != 0 {
                        return false;
                    }
                } else {
                    return false;
                }
            }
        }
        true
    } else {
        false
    }
}

pub(super) fn match_taps(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::PermanentTapped {
        object_id,
        player,
        incarnation,
        ..
    } = event
    else {
        return false;
    };
    let source_id = source_event_subject_id(source_context);
    // CR 400.7: a tap of an earlier incarnation of the trigger's own source
    // (tapped, then exiled and returned in the same resolution) happened to a
    // different object; the returned permanent has no relation to it. Checked
    // ahead of both branches, so self taps and self-referential `valid_card`
    // filters alike refuse it. A legacy event without an incarnation keeps
    // the storage-id reading.
    if *object_id == source_id
        && incarnation.is_some_and(|tapped| tapped != source_context.identity.reference.incarnation)
    {
        return false;
    }
    let tapped_matches = if trigger.valid_card.is_some() {
        valid_card_matches(trigger, state, *object_id, source_context)
    } else {
        *object_id == source_id
    };
    if !tapped_matches {
        return false;
    }
    match trigger.valid_target {
        // CR 603.2e: "becomes tapped" names no player, so anyone may have tapped it.
        // `Player` comes from an effect that targets a player, not from the event.
        None | Some(TargetFilter::Player) => true,
        // CR 701.26a + CR 109.5: "whenever you tap ..." reads the recorded player.
        // An event that recorded none matches no actor filter.
        Some(_) => player
            .is_some_and(|player| valid_player_matches(trigger, state, player, source_context)),
    }
}

pub(super) fn match_untaps(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    if let GameEvent::PermanentUntapped { object_id } = event {
        if trigger.valid_card.is_some() {
            valid_card_matches(trigger, state, *object_id, source_context)
        } else {
            *object_id == source_id
        }
    } else {
        false
    }
}

/// CR 603.2: only a settled first event proves a first-time qualifier.
fn life_occurrence_matches(trigger: &TriggerDefinition, position: LifeChangePosition) -> bool {
    match trigger.event_occurrence.unwrap_or_default() {
        EventOccurrence::Any => true,
        EventOccurrence::FirstEachTurn => position == LifeChangePosition::First,
    }
}

pub(super) fn match_life_gained(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::LifeChanged {
        player_id,
        amount,
        position,
        ..
    } = event
    {
        if *amount <= 0 || !life_occurrence_matches(trigger, *position) {
            return false;
        }
        // CR 119.3: optional per-event magnitude constraint ("gains exactly N life").
        if !life_amount_matches(trigger, *amount) {
            return false;
        }
        valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

/// CR 119.3: Check a `LifeChanged` event's magnitude against the trigger's
/// optional `life_amount` constraint. `amount` is signed (negative for loss);
/// the comparison uses its magnitude so the same combinator serves gain and
/// loss triggers. `None` (the common case) imposes no restriction.
fn life_amount_matches(trigger: &TriggerDefinition, amount: i32) -> bool {
    match trigger.life_amount {
        Some((cmp, threshold)) => cmp.evaluate(amount.abs(), threshold as i32),
        None => true,
    }
}

pub(super) fn match_life_lost(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::LifeChanged {
        player_id,
        amount,
        position,
        ..
    } = event
    {
        if *amount >= 0 || !life_occurrence_matches(trigger, *position) {
            return false;
        }
        // CR 119.3: optional per-event magnitude constraint ("loses exactly N life").
        if !life_amount_matches(trigger, *amount) {
            return false;
        }
        valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

/// CR 119.3: Match life changed events (gain or loss). Fires when `amount != 0`.
pub(super) fn match_life_changed(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::LifeChanged {
        player_id, amount, ..
    } = event
    {
        if *amount == 0 {
            return false;
        }
        // CR 119.3: optional per-event magnitude constraint ("gains or loses exactly N life").
        if !life_amount_matches(trigger, *amount) {
            return false;
        }
        valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

/// CR 107.14: Match energy gain events.
/// Fires on `GameEvent::EnergyChanged { delta > 0 }` when the triggering player
/// matches `valid_target` (typically `Controller`).
pub(super) fn match_counter_player_added_all(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    match event {
        GameEvent::EnergyChanged { player, delta } if *delta > 0 => {
            valid_player_matches(trigger, state, *player, source_context)
        }
        _ => false,
    }
}
pub(super) fn match_drawn(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::CardDrawn { player_id, .. } = event {
        valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

pub(super) fn match_player_action(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::PlayerPerformedAction {
        player_id,
        action,
        scry_bottom_count,
        ..
    } = event
    else {
        return false;
    };
    if !valid_player_matches(trigger, state, *player_id, source_context) {
        return false;
    }

    match trigger.mode {
        TriggerMode::SearchedLibrary => *action == PlayerActionKind::SearchedLibrary,
        TriggerMode::Scry => {
            // CR 701.22a + CR 701.22d + CR 603.2: a completed scry emits its
            // own action event with the number actually placed on bottom, and
            // the trigger predicate compares that preserved event-local value.
            *action == PlayerActionKind::Scry
                && trigger
                    .scry_bottom_count
                    .is_none_or(|(comparator, threshold)| {
                        scry_bottom_count.is_some_and(|count| {
                            comparator.evaluate(count as i32, threshold as i32)
                        })
                    })
        }
        TriggerMode::Surveil => *action == PlayerActionKind::Surveil,
        TriggerMode::CollectEvidence => *action == PlayerActionKind::CollectEvidence,
        TriggerMode::Investigated => *action == PlayerActionKind::Investigate,
        TriggerMode::PlayerPerformedAction => trigger
            .player_actions
            .as_ref()
            .is_some_and(|actions| actions.contains(action)),
        _ => false,
    }
}

pub(super) fn match_discarded(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::Discarded {
        player_id,
        object_id,
        ..
    } = event
    {
        // CR 603.2: The trigger event includes which player discarded; scope
        // "you"/"opponent" discard triggers through valid_target.
        if !valid_player_matches(trigger, state, *player_id, source_context) {
            return false;
        }
        if !valid_card_matches(trigger, state, *object_id, source_context) {
            return false;
        }
        true
    } else {
        false
    }
}

pub(super) fn match_sacrificed(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::PermanentSacrificed {
        object_id,
        incarnation,
        ..
    } = event
    else {
        return false;
    };
    // CR 603.10a: Sacrifice triggers "look back in time." The subject is read
    // from the battlefield departure record of the incarnation this sacrifice
    // moved, FIRST: a crewed Vehicle was a creature on the battlefield (Jaws,
    // Relentless Predator's "noncreature artifact" must not match it), although
    // the card in the graveyard is not one. The record is found by incarnation
    // (CR 400.7), so it still answers after the object has moved again.
    if let (Some(filter), Some(record)) = (
        trigger.valid_card.as_ref(),
        event_departure_row(state, *object_id, *incarnation),
    ) {
        let ctx = super::filter::FilterContext::from_trigger_source(source_context);
        return super::filter::matches_target_filter_on_zone_change_record(
            state, record, filter, &ctx,
        );
    }
    // No departure record (a legacy event, or no move): the sacrificed
    // permanent may already be in the graveyard with its granted
    // characteristics pruned (CR 400.7), or — for a token (CR 111.7) — have
    // ceased to exist and been removed from `state.objects` by a prior SBA pass.
    if valid_card_matches_with_lki(trigger, state, *object_id, source_context) {
        return true;
    }
    // CR 603.10a + CR 400.7: the sacrificed permanent's OWN "when you sacrifice
    // ~" trigger (Carrot Cake). The source context is the departed battlefield
    // incarnation, while the live object is already a new graveyard object, so a
    // `SelfRef` filter answered against the live object can never hold. When the
    // trigger's source IS the sacrificed object, answer the filter against its
    // battlefield departure record — the same look-back authority the ceased
    // (token) arm of `subject_filter_matches_with_lki` uses.
    if source_event_subject_id(source_context) != *object_id {
        return false;
    }
    // Bind to the departure row of THIS incarnation (the one the source context
    // was latched from), not merely the latest move of the id: the graveyard card
    // may already have moved again within the same batch.
    let Some(filter) = trigger.valid_card.as_ref() else {
        return false;
    };
    let Some(record) = state.zone_changes_this_turn.iter().rev().find(|change| {
        change.object_id == *object_id
            && change.from_zone == Some(Zone::Battlefield)
            && change
                .trigger_source_context
                .as_ref()
                .is_some_and(|ctx| ctx.identity.reference == source_context.identity.reference)
    }) else {
        return false;
    };
    let ctx = super::filter::FilterContext::from_trigger_source(source_context);
    super::filter::matches_target_filter_on_zone_change_record(state, record, filter, &ctx)
}

/// CR 400.7 + CR 603.10a: the battlefield departure row a destroy or sacrifice
/// event published for exactly the incarnation it moved, or `None` when the
/// event names no departed incarnation (the permanent did not leave, or a
/// legacy event).
fn event_departure_row(
    state: &GameState,
    object_id: ObjectId,
    incarnation: Option<u64>,
) -> Option<&crate::types::game_state::ZoneChangeRecord> {
    crate::types::game_state::exact_battlefield_departure_row(
        state,
        crate::types::identifiers::ObjectIncarnationRef::of(object_id, incarnation?),
    )
}

pub(super) fn match_destroyed(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::CreatureDestroyed {
        object_id,
        incarnation,
        ..
    } = event
    else {
        return false;
    };
    let Some(filter) = trigger.valid_card.as_ref() else {
        return true;
    };
    // CR 701.8a + CR 603.6c + CR 603.10a: destroying a permanent moves it from
    // the battlefield to its owner's graveyard, so a destroy trigger is a
    // leaves-the-battlefield ability and looks back in time. The subject is read
    // from its battlefield departure record FIRST, not the live graveyard card:
    // a crewed Vehicle was a creature on the battlefield (Jaws, Relentless
    // Predator's "noncreature artifact" must not match it), and a land made an
    // artifact by Liquimetal Coating was an artifact there. The record is the one
    // of the incarnation this destruction moved (CR 400.7), so a permanent that
    // came back during the same resolution (Come Back Wrong) is still read as it
    // was destroyed. Only when no departure is recorded (the move was prevented,
    // so the object never left) does the live object answer.
    match event_departure_row(state, *object_id, *incarnation) {
        Some(record) => {
            let ctx = super::filter::FilterContext::from_trigger_source(source_context);
            super::filter::matches_target_filter_on_zone_change_record(state, record, filter, &ctx)
        }
        None => valid_card_matches(trigger, state, *object_id, source_context),
    }
}

// CR 111.1 + CR 603.2: TokenCreated triggers fire on token-creation events.
// The token is already on the battlefield when the event is emitted (CR 111.7),
// so `state.objects[object_id]` carries the token's real controller and card
// types — used to evaluate the trigger's `valid_card` (type filter) and
// `valid_target` (controller-scope filter, e.g., `ControllerRef::You`).
pub(super) fn match_token_created(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::TokenCreated { object_id, .. } = event else {
        return false;
    };
    if !valid_card_matches(trigger, state, *object_id, source_context) {
        return false;
    }
    // CR 111.10: The token's controller is the player who created it.
    if let Some(token_controller) = state.objects.get(object_id).map(|o| o.controller) {
        if !valid_player_matches(trigger, state, token_controller, source_context) {
            return false;
        }
    }
    true
}

pub(super) fn match_turn_begin(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    _source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    matches!(event, GameEvent::TurnStarted { .. })
}

pub(super) fn match_phase(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::PhaseChanged { phase } = event {
        let phase_matches = if let Some(ref trigger_phase) = trigger.phase {
            phase == trigger_phase
        } else {
            true
        };
        // CR 102.1 + CR 800.4j: a step scoped to a player's turn belongs to no player while the
        // turn continues without an active player; an unscoped step ("each end step") still begins.
        phase_matches
            && phase_trigger_players(trigger, state, source_context)
                .is_none_or(|players| !players.is_empty())
    } else {
        false
    }
}

/// CR 603.2b + CR 805.4d: the turn players whose step a phase trigger with a per-player scope
/// (its `valid_target`) observes; `None` for one without, such as "your opponents' end step".
pub(crate) fn phase_trigger_players(
    trigger: &TriggerDefinition,
    state: &GameState,
    source_context: &TriggerSourceContext,
) -> Option<Vec<PlayerId>> {
    trigger.valid_target.as_ref()?;
    Some(
        crate::game::players::turn_players(state)
            .into_iter()
            .filter(|&player| valid_player_matches(trigger, state, player, source_context))
            .collect(),
    )
}

// CR 603.4: Match when the trigger's source becomes the target of a spell or ability.
pub(super) fn match_becomes_target(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    let GameEvent::BecomesTarget {
        target,
        source_id: targeting_spell_id,
        targeter,
        ..
    } = event
    else {
        return false;
    };

    // CR 115.1a + CR 115.1b: Trigger text like "of a spell" and "of an Aura spell"
    // constrains the targeting source to matching stack spell characteristics.
    if let Some(source_filter) = &trigger.valid_source {
        // CR 601.2c + CR 113.8: the event records what targeted, as it was
        // announced.
        let is_targeter = |entry: &&crate::types::game_state::StackEntry| {
            super::targeting::is_targeting_entry(state, entry, *targeting_spell_id, *targeter)
        };
        // First, try to find the entry on the stack (normal case)
        let targeting_entry = state.stack.iter().find(is_targeter);
        // CR 608.2: A resolving spell or ability follows its resolution steps even
        // after the local stack entry has been popped and saved in `resolving_stack_entry`.
        // Triggered abilities can emit BecomesTarget events during that effect execution.
        let targeting_entry =
            targeting_entry.or_else(|| state.resolving_stack_entry.as_ref().filter(is_targeter));
        let Some(targeting_entry) = targeting_entry else {
            return false;
        };
        if !super::targeting::stack_entry_matches_filter_for_trigger_source(
            state,
            targeting_entry,
            source_filter,
            source_context,
        ) {
            return false;
        }
    }

    match target {
        TargetRef::Object(object_id) => {
            // Check if the targeted object matches the trigger's valid_card filter.
            if let Some(filter) = &trigger.valid_card {
                // CR 109.2: a zone-less subject such as "a creature" (Horobi,
                // Death's Wail) means a creature permanent on the battlefield.
                // A creature card targeted in a graveyard (Nezumi Graverobber's
                // flip side) or exile is not "a creature", so it does not fire
                // the trigger even though the card has the creature type.
                if super::filter::filter_denotes_battlefield_permanent(filter)
                    && state
                        .objects
                        .get(object_id)
                        .is_none_or(|obj| obj.zone != Zone::Battlefield)
                {
                    return false;
                }
                valid_card_matches(trigger, state, *object_id, source_context)
            } else {
                *object_id == source_id
            }
        }
        // CR 115.1 + CR 603.2e: a player becomes the target. Two independent ways a
        // becomes-target trigger can fire on a player target, kept apart because
        // `valid_target` is overloaded as the EFFECT-target slot:
        //   (1) PURE player subject (no object axis) — e.g. "Whenever you become the
        //       target of a spell". The subject filter lives in `valid_target`; the
        //       retained `valid_card.is_none()` guard prevents an OBJECT-subject
        //       trigger whose EFFECT targets a player (Venerated Rotpriest: "...a
        //       creature you control becomes the target..., target opponent gets a
        //       poison counter") from over-firing on a player target.
        //   (2) MIXED "a player or <permanent>" subject (Loki) — the SUBJECT's player
        //       leaf is routed to `valid_subject_player`, distinct from the effect
        //       slot, so it fires on a player target even though `valid_card` carries
        //       the permanent half.
        TargetRef::Player(player_id) => {
            let pure_player_subject = trigger.valid_card.is_none()
                && trigger.valid_target.is_some()
                && valid_player_matches(trigger, state, *player_id, source_context);
            let mixed_subject_player =
                trigger.valid_subject_player.as_ref().is_some_and(|filter| {
                    player_matches_filter(filter, state, *player_id, source_context)
                });
            pure_player_subject || mixed_subject_player
        }
    }
}

/// CR 700.13: Match CommitCrime triggers — scoped by trigger.valid_target.
///
/// `valid_target` controls which player's crimes activate the trigger:
/// - `Controller` → only controller's crimes (e.g., "whenever you commit a crime")
/// - `Typed(Opponent)` → only an opponent's crimes (e.g., "whenever an opponent commits a crime")
/// - `Player` → any player's crimes (e.g., "whenever a player commits a crime")
/// - `None` → any player's crimes (no-filter fallback)
pub(super) fn match_commit_crime(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::CrimeCommitted { player_id } = event {
        // CR 700.13: Scope the trigger to the acting player via valid_target.
        valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

/// CR 720.3b: Match CaseSolved events for the trigger's source object.
pub(super) fn match_case_solved(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    matches!(event, GameEvent::CaseSolved { object_id } if *object_id == source_id)
}

/// CR 717.2a: "When this Class becomes level N" triggers.
pub(super) fn match_class_level_gained(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    matches!(event, GameEvent::ClassLevelGained { object_id, .. } if *object_id == source_id)
}

pub(super) fn match_land_played(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::LandPlayed {
        object_id,
        player_id,
        from_zone,
        ..
    } = event
    {
        // CR 305.1 + CR 603.2: Scope the trigger to the acting player.
        // "whenever you play a land" → valid_target = Controller;
        // "whenever an opponent plays a land" → valid_target = Opponent filter.
        if !valid_player_matches(trigger, state, *player_id, source_context) {
            return false;
        }
        match &trigger.valid_card {
            None => true,
            Some(filter) => state.objects.get(object_id).is_some_and(|obj| {
                let record =
                    obj.snapshot_for_zone_change(*object_id, Some(*from_zone), Zone::Battlefield);
                let ctx = super::filter::FilterContext::from_trigger_source(source_context);
                super::filter::matches_target_filter_on_zone_change_record(
                    state, &record, filter, &ctx,
                )
            }),
        }
    } else {
        false
    }
}

/// CR 601.1a + CR 701.18b: A player "plays a card" by playing a land or casting
/// a spell. "Whenever you play a card" therefore fires on either a `LandPlayed` or a
/// `SpellCast` event by the relevant player — the union of the two underlying
/// matchers. (A spell *copy* is not played — CR 707.10 — and is rejected by
/// `match_spell_cast`'s class gate for the `PlayCard` mode.)
fn match_play_card_without_reader(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    match_play_card(event, trigger, source_context, state, None)
}

pub(super) fn match_play_card(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
    reader: Option<LinkedAbilitySource>,
) -> bool {
    // CR 607.2a + CR 603.2: Test the pair captured by the play itself.
    // The permission used to play the card is independent of this link.
    match trigger.play_origin_qualifier {
        None => {}
        Some(PlayOriginQualifier::ExiledWithSource) => {
            let linked_exile = match event {
                GameEvent::SpellCast { linked_exile, .. }
                | GameEvent::LandPlayed { linked_exile, .. } => linked_exile,
                _ => return false,
            };
            if !reader.is_some_and(|reader| linked_exile.contains(&reader)) {
                return false;
            }
        }
    }
    if match_spell_cast(event, trigger, source_context, state) {
        return true;
    }
    // CR 601.1a + CR 305.1: the land-play half honors the same play-origin
    // constraint the cast half routes through `spell_cast_origin`. The shared
    // `PlayCard` def can't carry the origin on `valid_card` (the cast half's
    // spell is on the stack at fire time, not its play origin), so the land
    // half consults `spell_cast_origin` directly here. `Any` → matches every
    // origin → plain "play a land" triggers are unaffected.
    if let GameEvent::LandPlayed { from_zone, .. } = event {
        if !trigger.spell_cast_origin.matches_from(&Some(*from_zone)) {
            return false;
        }
    }
    match_land_played(event, trigger, source_context, state)
}

pub(super) fn match_mana_added(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    _source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    matches!(event, GameEvent::ManaAdded { .. })
}

/// CR 605.1b: Matches one aggregate production event from a mana
/// ability. This deliberately does not consume `ManaAdded`, whose per-unit
/// accounting would fire a multi-mana ability's trigger more than once.
pub(super) fn match_mana_ability_produced(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::ManaAbilityProduced {
        player_id,
        source_id,
        produced,
        resolution,
        ..
    } = event
    else {
        return false;
    };
    if !taps_for_mana_card_matches(trigger, state, *source_id, source_context)
        || !valid_player_matches(trigger, state, *player_id, source_context)
    {
        return false;
    }
    match trigger.mana_ability_produced.as_ref() {
        Some(ManaAbilityProducedFilter::SourceChosenColor) => state
            .objects
            .get(&source_event_subject_id(source_context))
            .and_then(|source| source.chosen_color())
            .is_some_and(|color| {
                produced.contains(&crate::game::mana_sources::mana_color_to_type(&color))
            }),
        // CR 603.2c + CR 608.2p: Observe each resolution once.
        None => !resolution.is_recipient_only(),
    }
}

// ---------------------------------------------------------------------------
// Promoted Trigger Matchers
// ---------------------------------------------------------------------------

/// CR 509.3c/509.3d: promoted attacker-blocked modes consume declaration or
/// attacker-side effect events, preserving first-transition versus per-pair scope.
pub(super) fn match_attacker_blocked(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    if let GameEvent::BlockersDeclared { assignments, .. } = event {
        // Check if source is among the attackers that got blocked
        assignments
            .iter()
            .any(|(_, attacker)| *attacker == source_id)
    } else {
        // CR 509.3c/509.3d: use the same first-transition and creature-qualified
        // authority as ordinary becomes-blocked triggers. Keep the established
        // declared-blocker verdict above unchanged.
        match event {
            GameEvent::AttackerBecameBlocked { .. }
            | GameEvent::AttackerBecameBlockedByFilteredBlocker { .. } => {
                !matching_becomes_blocked_events(event, trigger, source_context, state).is_empty()
            }
            _ => false,
        }
    }
}

/// AttackerUnblocked: fires when source attacked but was not assigned any blockers.
pub(super) fn match_attacker_unblocked(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    if let GameEvent::BlockersDeclared { .. } = event {
        state
            .combat
            .as_ref()
            .and_then(|combat| {
                combat
                    .attackers
                    .iter()
                    .find(|attacker| attacker.object_id == source_id)
            })
            .is_some_and(|attacker| !attacker.blocked)
    } else {
        false
    }
}

/// Milled: fires on the CR 701.17a mill action itself, whatever zone the card
/// reached. CR 701.17c lets an effect find a milled card "in the zone it moved
/// to from the library", so a graveyard-diverting replacement (Rest in Peace,
/// Leyline of the Void) does not disqualify the trigger — the keyword action
/// still occurred. `GameEvent::Milled` carries that decision; the only gate left
/// here is the trigger's own `valid_card`.
pub(super) fn match_milled(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::Milled { object_id, .. } = event {
        valid_card_matches(trigger, state, *object_id, source_context)
    } else {
        false
    }
}

/// CR 603.10a + CR 603.6c: The trigger's source-zone constraint, folding the
/// disjunctive `origin_zones` over the scalar `origin`. `default_origin` is the
/// zone the trigger's verb implies when neither field is set (leaves-the-
/// battlefield defaults to Battlefield; the exiled/changes-zone family to any).
/// Single authority for every zone-change matcher so the fold cannot drift.
pub(crate) fn zone_change_origin(
    trigger: &TriggerDefinition,
    default_origin: Option<Zone>,
) -> OriginConstraint {
    if !trigger.origin_zones.is_empty() {
        OriginConstraint::OneOf(trigger.origin_zones.clone())
    } else if let Some(origin) = trigger.origin {
        OriginConstraint::Equals(origin)
    } else if let Some(default_origin) = default_origin {
        OriginConstraint::Equals(default_origin)
    } else {
        OriginConstraint::Any
    }
}

/// Exiled: fires when a card moves to Exile zone.
pub(super) fn match_exiled(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::ZoneChanged {
        object_id,
        from,
        to,
        record,
        ..
    } = event
    {
        // CR 800.4a: an object that left the game with its owner was not exiled.
        if *to != Zone::Exile || record.departure.left_game() {
            return false;
        }
        // CR 603.6c: "is exiled from [zone]" restricts the source zone; the
        // unconstrained form keeps `OriginConstraint::Any`.
        if !zone_change_origin(trigger, None).matches_from(from) {
            return false;
        }
        if !valid_card_matches(trigger, state, *object_id, source_context) {
            return false;
        }
        true
    } else {
        false
    }
}

/// CR 701.3a + CR 603.2e: Attached triggers compare the object that became attached
/// (`valid_card`) with the host it is attached to (`valid_target`).
///
/// A trigger whose subject is not its own source ("Whenever an Aura you control
/// becomes attached to a creature you control") must declare a host filter. Both
/// filters are evaluated on the state the trigger scan passes in. CR 603.10 reads
/// the objects immediately after the attach; when more instructions of the same
/// resolution run before the scan, they can change the answer.
pub(super) fn match_attached(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    let GameEvent::Attached {
        attachment_id,
        target,
    } = event
    else {
        return false;
    };
    let attachment_id = *attachment_id;

    // Fail closed (engine convention, not a CR rule): a trigger whose subject is
    // another object must name the host it watches (CR 701.3a); only the
    // source's own attachment may omit it.
    if attachment_id != source_id && trigger.valid_target.is_none() {
        return false;
    }

    valid_card_matches(trigger, state, attachment_id, source_context)
        && trigger
            .valid_target
            .as_ref()
            .map(|filter| target_ref_matches_filter(target, filter, state, source_context))
            .unwrap_or(true)
}

fn target_ref_matches_filter(
    target: &TargetRef,
    filter: &TargetFilter,
    state: &GameState,
    source_context: &TriggerSourceContext,
) -> bool {
    match target {
        TargetRef::Object(object_id) => {
            target_filter_matches_object(state, *object_id, filter, source_context)
        }
        TargetRef::Player(player_id) => {
            // CR 303.4b: an Aura may be attached to a player, but an object host
            // phrase ("this creature", "a creature you control") never describes
            // one; only a filter that can name a player may match a player host.
            if !damage_recipient_filter_can_match_player(filter) {
                return false;
            }
            player_matches_filter(filter, state, *player_id, source_context)
        }
    }
}

fn unattach_target_matches(
    trigger: &TriggerDefinition,
    old_target: &TargetRef,
    state: &GameState,
    source_context: &TriggerSourceContext,
) -> bool {
    trigger
        .valid_target
        .as_ref()
        .is_none_or(|filter| target_ref_matches_filter(old_target, filter, state, source_context))
}

/// Unattach: fires when an attachment ceases to be attached.
/// CR 701.3d covers explicit unattach effects, reattachment to a different
/// host, and the attached object or host leaving the battlefield.
pub(super) fn match_unattach(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    match event {
        GameEvent::Unattached {
            attachment_id,
            old_target,
            ..
        } => {
            *attachment_id == source_id
                && valid_card_matches(trigger, state, *attachment_id, source_context)
                && unattach_target_matches(trigger, old_target, state, source_context)
        }
        GameEvent::ZoneChanged {
            object_id, from, ..
        } if *from == Some(Zone::Battlefield) => {
            let old_target = TargetRef::Object(*object_id);
            valid_card_matches(trigger, state, source_id, source_context)
                && unattach_target_matches(trigger, &old_target, state, source_context)
                && source_context
                    .source_read(state)
                    .attached_to()
                    .and_then(|t| t.as_object())
                    .map(|attached| attached == *object_id)
                    .unwrap_or(false)
        }
        _ => false,
    }
}

/// Cycled: fires when a player cycles a card.
pub(super) fn match_cycled(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::Cycled {
        player_id,
        object_id,
    } = event
    {
        if !valid_player_matches(trigger, state, *player_id, source_context) {
            return false;
        }
        valid_card_matches(trigger, state, *object_id, source_context)
    } else {
        false
    }
}

/// CR 702.29d: CycledOrDiscarded — "Whenever a player cycles or discards a card."
/// Matches ONLY the `Discarded` event, not `Cycled`: cycling always emits a
/// `Discarded` event in addition to its `Cycled` event (CR 702.29a — cycling is
/// "Discard this card …"), so matching `Discarded` alone fires the trigger
/// exactly once for both plain discards and cycling. Also matching `Cycled`
/// would double-fire on a cycle, violating CR 702.29d ("These abilities trigger
/// only once when a card is cycled").
pub(super) fn match_cycled_or_discarded(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::Discarded {
        player_id,
        object_id,
        ..
    } = event
    {
        if !valid_player_matches(trigger, state, *player_id, source_context) {
            return false;
        }
        valid_card_matches(trigger, state, *object_id, source_context)
    } else {
        false
    }
}

/// CR 701.24a: Shuffled — fires when a player shuffles their library.
/// Uses `PlayerPerformedAction { ShuffledLibrary }` to identify the acting
/// player, then gates on `trigger.valid_target` (e.g. Cosi's Trickster:
/// "Whenever an opponent shuffles their library").
pub(super) fn match_shuffled(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::PlayerPerformedAction {
        player_id,
        action: PlayerActionKind::ShuffledLibrary,
        ..
    } = event
    else {
        return false;
    };
    valid_player_matches(trigger, state, *player_id, source_context)
}

/// Revealed: fires when a card is revealed.
pub(super) fn match_revealed(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    _source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    matches!(
        event,
        GameEvent::EffectResolved {
            kind: EffectKind::Reveal,
            ..
        }
    )
}

/// Card-identity predicate for `TapsForMana` triggers: does the permanent that
/// was tapped for mana (`mana_source`) match the trigger's `valid_card` filter
/// (or, absent a filter, equal the trigger source itself)?
///
/// CR 106.12a + CR 608.2h: Evaluated with LKI fallback
/// (`valid_card_matches_with_lki`). A "tapped for mana" trigger triggers when
/// the mana ability resolves and produces mana (CR 106.12a), and the mana
/// source may already have left the battlefield as part of paying that
/// ability's activation cost before then (e.g., Tinder Farm sacrificed as
/// cost under Yavimaya and Vernal Bloom), so its characteristics are read
/// through last-known information (CR 608.2h), where the layer state the
/// departure snapshot captured still applies.
///
/// Extracted as a standalone authority so the aura mana-refund probe
/// (`mana_sources::aura_taps_for_mana_sources_for_land`) can ask the same
/// question without synthesizing a `GameEvent`.
pub(crate) fn taps_for_mana_card_matches(
    trigger: &TriggerDefinition,
    state: &GameState,
    mana_source: ObjectId,
    source_context: &TriggerSourceContext,
) -> bool {
    if trigger.valid_card.is_some() {
        valid_card_matches_with_lki(trigger, state, mana_source, source_context)
    } else {
        mana_source == source_event_subject_id(source_context)
    }
}

/// TapsForMana: fires when source taps and produces mana.
///
/// CR 106.12a: triggers once per resolution of a mana ability whose activation
/// cost includes `{T}` — keyed off `GameEvent::TappedForMana`, which the engine
/// emits exactly once per such resolution (not once per mana unit).
pub(super) fn match_taps_for_mana(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::TappedForMana {
        player_id,
        source_id: mana_source,
        produced,
        ..
    } = event
    {
        if !taps_for_mana_card_matches(trigger, state, *mana_source, source_context) {
            return false;
        }

        if let Some(required) = &trigger.taps_for_mana_produced {
            if !produced
                .iter()
                .any(|mana_type| required.contains(mana_type))
            {
                return false;
            }
        }

        valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

/// CR 603.2 + CR 613.1b + CR 603.10d: ChangesController. Fires on the
/// `ControllerChanged` event every control-change instruction publishes:
/// targeted `GainControl`, `GainControlAll`, `GiveControl`,
/// `apply_permanent_control_change`, `exchange_control::resolve` (CR 701.12a,
/// success path only) and the until-end-of-turn reversion in
/// `turns::execute_cleanup` (CR 514.2). Control a full layer evaluation derives
/// without an instruction (a static ability's layer-2 effect such as Control
/// Magic or Confiscate entering or leaving, a lapsed `ForAsLongAs` duration) is
/// published from that pass's controller diff
/// (`layers::queue_derived_control_changes`, drained by
/// `layers::publish_layer_control_changes`), deduplicated against the
/// instruction publishers.
///
/// This publishes every control change actually derived by a full layer
/// evaluation, without duplicating existing instruction publication. It does
/// not guarantee that every rules-required control transition is derived;
/// phase-rs/phase#10947 remains.
///
/// The producers are the CR 603.10d look-back abilities: "When you lose control
/// of ~" (Khârn the Betrayer, Duplicity, Gustha's Scepter), the Stolen Uniform
/// delayed reflexive, and "Whenever an opponent gains control of a permanent
/// from you" (Zidane, Tantalus Thief; `valid_target` names the gaining player).
///
/// The gain side, "When you gain control of ~ [from another player]" (Risky
/// Move), triggers on the board immediately after the event (CR 603.10). The
/// changing object is "~" itself (`valid_card`), and "you" is the gainer, whom
/// `collect_matching_triggers_inner` makes the trigger's controller (CR
/// 603.3a). A non-self source fires when its controller is the gainer. An
/// instruction-published change is collected from the board and matched on it.
/// A layer-derived change is published at a later drain, so the pass that
/// derived it latches the gain-side watchers then; they are collected from that
/// latch, and the subject is judged on the observation, as for the lose side
/// (CR 113.7a: the trigger outlives a source destroyed before publication).
///
/// The lose side looks back in time (CR 603.10d) and is judged entirely on the
/// event's evidence, which the instruction captured immediately before its
/// first mutation (CR 603.10: "the existence of those abilities and the
/// appearance of objects immediately prior to the event"):
///   * `Unrecorded` evidence (a pre-change saved payload, or a fan-out shape
///     outside the capture contract) authorizes nothing. It is never
///     reconstructed from current state.
///   * CR 110.1: the subject was a permanent, judged by its observed zone. A
///     spell changing control on the stack (CR 109.4) never matches, and a
///     permanent stolen and then sacrificed or exiled in the same resolution
///     still does.
///   * `valid_card` is judged on the observed subject: `SelfRef` by exact
///     incarnation (CR 400.7), `SpecificObject` (Stolen Uniform's bound
///     Equipment) by id, and any other filter only when an event snapshot can
///     answer it exactly.
///   * "you" is the source context's controller: for a printed trigger, the
///     watcher latched immediately before the change (the collector admits
///     printed lose-side definitions only from that latch); for a delayed
///     trigger, its creation-time controller (CR 603.7d). The event fires only
///     when "you" is the old controller (CR 603.2).
///   * `valid_target` judges the gaining player relative to that "you" ("an
///     opponent gains control … from you", CR 102.2 / CR 102.3).
pub(super) fn match_changes_controller(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let TriggerMode::ChangesController { side } = &trigger.mode else {
        return false;
    };
    let GameEvent::ControllerChanged {
        object_id,
        old_controller,
        new_controller,
        evidence,
    } = event
    else {
        return false;
    };
    if old_controller == new_controller {
        return false;
    }
    match side {
        ControlChangeSide::Gains => {
            // CR 603.10 + CR 113.7a: a layer-derived change's gain side is
            // collected only from the watchers latched immediately after it
            // (`triggers::latched_control_change_side`). Its source may have
            // left by publication, so the subject is judged on the event's
            // observation and "you" is the latched controller.
            if let Some(observation) = state
                .control_change_observation(*evidence)
                .filter(|observation| observation.gain_watchers.is_some())
            {
                return observed_subject_matches(
                    state,
                    trigger,
                    &observation.subject,
                    source_context,
                ) && (source_event_subject_id(source_context) == *object_id
                    || source_context.lki.controller == *new_controller);
            }
            if !valid_card_matches(trigger, state, *object_id, source_context) {
                return false;
            }
            source_event_subject_id(source_context) == *object_id
                || source_context.source_read(state).controller() == *new_controller
        }
        ControlChangeSide::Loses => {
            let Some(observation) = state.control_change_observation(*evidence) else {
                return false;
            };
            let you = source_context.lki.controller;
            if !observed_subject_matches(state, trigger, &observation.subject, source_context)
                || *old_controller != you
            {
                return false;
            }
            // `Controller` here is the legacy lose-control payload: before
            // this slot named the gaining player, the lose-control delayed
            // builder stamped the losing "you" into it, and saved games still
            // carry that. The gainer is never "you" (old == you != new), so it
            // is read as that legacy encoding of the mode's own direction: no
            // gainer constraint.
            match &trigger.valid_target {
                None | Some(TargetFilter::Controller) => true,
                Some(filter) => {
                    player_matches_filter_as(filter, state, *new_controller, you, source_context)
                }
            }
        }
    }
}

/// CR 110.1 + CR 400.7: a control-change trigger's `valid_card` judged on the
/// event's observed subject rather than the board: the subject was a permanent
/// (its observed zone; a spell changing control on the stack, CR 109.4, never
/// matches), `SelfRef` by exact incarnation, `SpecificObject` by id, and any
/// other filter only when an event snapshot can answer it exactly.
fn observed_subject_matches(
    state: &GameState,
    trigger: &TriggerDefinition,
    subject: &crate::types::events::EventObjectSnapshot,
    source_context: &TriggerSourceContext,
) -> bool {
    if subject.zone != Zone::Battlefield {
        return false;
    }
    observed_subject_matches_filter(state, trigger.valid_card.as_ref(), subject, source_context)
}

/// CR 400.7 + CR 603.10a / CR 701.44c: a `valid_card` filter judged on an
/// event's observed subject snapshot (look-back triggers read it per CR
/// 603.10a; an explore's departed explorer is judged by its last known
/// information per CR 701.44c): `SelfRef` by exact incarnation, `SpecificObject` by id,
/// and any other filter only when the snapshot can answer it exactly. Shared
/// by trigger matching and batch subject counting so both read one predicate.
fn observed_subject_matches_filter(
    state: &GameState,
    valid_card: Option<&TargetFilter>,
    subject: &crate::types::events::EventObjectSnapshot,
    source_context: &TriggerSourceContext,
) -> bool {
    match valid_card {
        None => true,
        Some(TargetFilter::SelfRef) => subject.identity == source_context.identity.reference,
        Some(TargetFilter::SpecificObject { id }) => subject.identity.object_id == *id,
        Some(filter) => {
            crate::types::events::EventObjectSnapshot::classify_filter_shape(filter)
                == crate::types::events::EventObjectFilterSupport::Supported
                && super::filter::matches_target_filter_on_event_snapshot(
                    state,
                    subject,
                    filter,
                    &super::filter::FilterContext::from_trigger_source(source_context),
                )
        }
    }
}
/// CR 712.11: Transformed trigger — fires when an object transforms.
/// Uses `GameEvent::Transformed { object_id }` which carries the actual transforming object.
/// If `valid_source` is set (e.g., `SelfRef` for "~ transforms"), only fires when the
/// transforming object matches.
///
/// Note: We intentionally do NOT match `EffectResolved { kind: Transform }` because its
/// `source_id` is the ability source, not the transforming object — they differ for
/// external transforms (e.g., card A transforms card B).
pub(super) fn match_transformed(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::Transformed { object_id } = event {
        valid_source_matches(trigger, state, *object_id, source_context)
    } else {
        false
    }
}

/// Fight: fires when creatures fight.
pub(super) fn match_fight(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    _source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    matches!(
        event,
        GameEvent::EffectResolved {
            kind: EffectKind::Fight,
            ..
        }
    )
}

/// Always/Immediate: matches any event.
pub(super) fn match_always(
    _event: &GameEvent,
    _trigger: &TriggerDefinition,
    _source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    true
}

/// CR 701.44b: Explored — fires when a permanent explores (`GameEvent::Explored`).
/// CR 701.44a: a qualified trigger ("explores a land card" / "explores a nonland
/// card") fires only when the explore's revealed card took that branch; an
/// explore that revealed nothing (an empty library) satisfies no qualifier.
/// `valid_card` (e.g. "whenever a creature you control explores") is checked
/// against the event's snapshot of the exploring permanent — CR 701.44c: its
/// last known information when it left the battlefield (or ceased to exist)
/// before the explore completed, never the live object at the same id.
/// CR 603.10 + CR 702.26b + CR 702.26d: an explorer still on the battlefield
/// but phased out immediately after its explore is treated as though it does
/// not exist and not under its controller's control, so no "a creature (you
/// control) explores" condition matches it (`explorer_observable`).
pub(super) fn match_explored(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::Explored { explorer, revealed } = event else {
        return false;
    };
    let TriggerMode::Explored { revealed: required } = &trigger.mode else {
        return false;
    };
    if let Some(required) = required {
        if *revealed != Some(*required) {
            return false;
        }
    }
    // CR 400.2: a snapshot dropped from a viewer's copy names no explorer, so
    // it matches nothing (fail closed).
    explorer.as_deref().is_some_and(|explorer| {
        explorer_observable(state, explorer)
            && observed_subject_matches(state, trigger, explorer, source_context)
    })
}

/// CR 701.44b + CR 603.10 + CR 702.26b + CR 702.26d + CR 701.44c: an explore's
/// explorer, as explore triggers see it. Trigger conditions read objects as
/// they exist immediately after the explore: an explorer still on the
/// battlefield but phased out is treated as though it does not exist, so no
/// "a creature (you control) explores" condition matches it, whatever the
/// filter. A departed explorer is judged on its snapshot (its last known
/// information, CR 701.44c), exactly as before; a phased-in one on its live
/// snapshot.
///
/// The phasing is read live on the snapshot's exact incarnation. `match_explored`
/// reads it in the action that published the explore, when nothing can have
/// changed it. The "that many" count (`count_matching_trigger_event_subjects`)
/// may read it later, at the trigger's resolution. No printed explore trigger
/// uses that count.
fn explorer_observable(
    state: &GameState,
    explorer: &crate::types::events::EventObjectSnapshot,
) -> bool {
    !super::effects::explore::explorer_phased_out(state, explorer.identity)
}

/// CR 701.57a: Discover — fires when a discover effect resolves.
pub(super) fn match_discover(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::EffectResolved {
        kind: EffectKind::Discover,
        source_id: discoverer_id,
        ..
    } = event
    else {
        return false;
    };
    if trigger.valid_card.is_some() {
        valid_card_matches(trigger, state, *discoverer_id, source_context)
    } else {
        true
    }
}

/// CR 701.46a: Adapt — fires when a permanent adapts.
pub(super) fn match_adapt(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    let GameEvent::EffectResolved {
        kind: EffectKind::Adapt,
        source_id: adapted_id,
        ..
    } = event
    else {
        return false;
    };
    if trigger.valid_card.is_some() {
        valid_card_matches(trigger, state, *adapted_id, source_context)
    } else {
        *adapted_id == source_id
    }
}

/// CR 701.50f: Connives — fires when a permanent connives.
/// `valid_card` scopes the CONNIVER (the permanent that connived). With no
/// filter, this is "this creature connives" — match the source by identity
/// (Ultron's self-connive).
pub(super) fn match_connives(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::EffectResolved {
        kind: EffectKind::Connive,
        source_id: conniver_id,
        subject,
    } = event
    else {
        return false;
    };
    if let Some(subject) = subject {
        if let Some(filter) = &trigger.valid_card {
            return super::filter::matches_target_filter_on_event_snapshot(
                state,
                subject,
                filter,
                &super::filter::FilterContext::from_trigger_source(source_context),
            );
        }
        return subject.identity == source_context.identity.reference;
    }

    // Legacy events have no exact subject snapshot. They cannot arise from the
    // current connive pipeline, but retain the prior LKI fallback for archived
    // test fixtures and historic event logs.
    let source_id = source_event_subject_id(source_context);
    if trigger.valid_card.is_some() {
        // CR 603.10a + CR 111.7: Connive triggers look back in time. The conniver is
        // routinely gone by the time this event is matched — killed in response while the
        // connive ability was on the stack, so the ability resolved from LKI (CR 608.2)
        // and emitted this completion event naming an object that has left the
        // battlefield, or ceased to exist outright if it was a token. Resolving that raw
        // `ObjectId` against live state silently drops the trigger.
        valid_card_matches_with_lki(trigger, state, *conniver_id, source_context)
    } else {
        *conniver_id == source_id
    }
}

/// CR 702.143a: Foretell — fires when a player foretells a card.
pub(super) fn match_foretell(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::Foretold {
        player_id,
        object_id,
    } = event
    else {
        return false;
    };
    if !valid_player_matches(trigger, state, *player_id, source_context) {
        return false;
    }
    if trigger.valid_card.is_some() {
        valid_card_matches(trigger, state, *object_id, source_context)
    } else {
        true
    }
}

/// CR 702.110b + CR 603.10a + CR 400.7 + CR 111.7: "exploits a creature"
/// fires when the actor in `CreatureExploited.exploiter` matches `valid_source`
/// and the sacrificed victim's captured battlefield appearance matches
/// `valid_card`. The departure record remains authoritative after the victim
/// changes zones or a token ceases to exist. With no actor filter, the actor
/// defaults to the trigger source ("this creature exploits").
pub(super) fn match_exploited(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    let GameEvent::CreatureExploited {
        exploiter, record, ..
    } = event
    else {
        return false;
    };
    let actor_matches = match trigger.valid_source.as_ref() {
        Some(filter) => exploiter_matches_subject_filter(state, *exploiter, filter, source_context),
        None => *exploiter == source_id,
    };
    actor_matches
        && trigger.valid_card.as_ref().is_none_or(|filter| {
            super::filter::matches_target_filter_on_zone_change_record(
                state,
                record,
                filter,
                &super::filter::FilterContext::from_trigger_source(source_context),
            )
        })
}

/// CR 603.10a + CR 400.7: Match an exploiter against the trigger's subject
/// filter. Exploit emits `CreatureExploited` only AFTER the sacrifice resolves
/// (CR 702.110b), so a creature that exploited ITSELF is already in the
/// graveyard and its live object has had all battlefield characteristics
/// (control, types, granted abilities) stripped. A typed filter like "a
/// creature you control" would then fail to match. When the exploiter has left
/// the battlefield, evaluate the filter against its last-known battlefield
/// snapshot (`lki_cache`) instead of the stripped graveyard object. An exploiter
/// that sacrificed a DIFFERENT creature is still on the battlefield and matches
/// on the live path.
fn exploiter_matches_subject_filter(
    state: &GameState,
    exploiter: ObjectId,
    filter: &TargetFilter,
    source_context: &TriggerSourceContext,
) -> bool {
    subject_filter_matches_with_lki(state, exploiter, filter, source_context)
}

/// CR 603.10a + CR 400.7 + CR 111.7: Match a look-back trigger's subject filter against
/// an object that may no longer carry its battlefield appearance.
///
/// "Look back in time" triggers — sacrifice (CR 701.21a), exploit (CR 702.110b), connive
/// (CR 701.50a) — are matched against an object that may already have left the
/// battlefield. Two distinct things can go wrong on the live path:
///
/// * the object is in the graveyard with its *granted* characteristics pruned (CR 400.7),
///   so a typed filter that depended on a continuous effect no longer holds; or
/// * the object was a token, has ceased to exist (CR 111.7), and the SBA purge removed it
///   from `state.objects` entirely — so `filter_inner` cannot see it at all and returns
///   `false` for every filter.
///
/// Match the live object first; when the subject has CEASED to exist, prefer its own
/// departure record (CR 608.2i + CR 608.2h) over the ObjectId-keyed cache; otherwise fall
/// back to the last-known-information snapshot captured on battlefield exit
/// (`apply_zone_exit_cleanup`, zones.rs).
///
/// Single authority for the four call sites that reach this fallback: `match_sacrificed`,
/// `exploiter_matches_subject_filter`, `match_connives`, and — verdict-inert — the
/// `match_saga_chapter_ability` observer arm, which rejects any subject absent from
/// `state.objects` on the statement after it calls in.
///
/// Note a printed card keeps its `core_types` and `controller` across a zone change, and
/// `filter_inner` has no zone gate, so the *ceased-to-exist token* is the vector that
/// actually discriminates this helper from a bare live match — a regression test that
/// merely moves a printed creature to the graveyard passes either way and proves nothing.
pub(super) fn subject_filter_matches_with_lki(
    state: &GameState,
    object_id: ObjectId,
    filter: &TargetFilter,
    source_context: &TriggerSourceContext,
) -> bool {
    if target_filter_matches_object(state, object_id, filter, source_context) {
        return true;
    }
    // CR 608.2i + CR 608.2h + CR 400.7: when the subject has CEASED to exist
    // (CR 704.5d/e), its departure record — not the ObjectId-keyed
    // `lki_cache` — is the authority. CR 608.2i is what entitles a look-back
    // trigger to read the recorded past state at all; CR 400.7 is why the
    // answer must carry an incarnation, which the record's
    // `trigger_source_context` has and an id-keyed snapshot cannot.
    //
    // WHICH AXES THIS ACTUALLY MOVES, measured over the whole engine suite:
    // `matches_target_filter_on_lki_snapshot` copies name, types, keywords,
    // P/T, base P/T, colors, mana value, controller, owner, attachments and
    // `is_suspected` from the snapshot VERBATIM, so a typed/controller
    // filter is answered identically by both paths and cannot change. It
    // differs only where it SYNTHESIZES: `trigger_source_context: None`
    // (so `SelfRef` / `OriginalSource` are unsatisfiable), `is_token` read
    // from `state.objects` (so always FALSE for a ceased subject),
    // `from_zone: None`, and a zeroed `combat_status`.
    //
    // Two production shapes are measured to reach here and flip:
    //   * `match_exploited` — every "When this creature exploits a creature"
    //     trigger carries `valid_card: SelfRef`; a ceased exploiter matched
    //     none of them before this block.
    //   * `match_sacrificed` — a Saga TOKEN sacrificed by CR 704.5s is
    //     ceased by CR 704.5d LATER IN THE SAME SBA PASS, before that pass's
    //     events are collected, so a `FilterProp::Token` observer
    //     (Mirkwood Bats and nine siblings) saw `is_token == false`.
    // An ordinary effect- or cost-driven sacrifice does NOT reach here: its
    // `PermanentSacrificed` shares a buffer with the move and is collected
    // before the action's SBA loop, so the subject is still present.
    // `match_connives` CAN reach this block with a ceased subject (see
    // `connives_typed_filter_matches_ceased_to_exist_token_conniver_via_lki`),
    // but its verdict cannot move: all three `Connives` observers carry a
    // copied-verbatim `Typed { Creature, controller: You }` filter, which the
    // record and the cache path answer identically.
    // `match_saga_chapter_ability`'s observer arm can execute this block but
    // cannot change its verdict either — it rejects any subject absent from
    // `state.objects` on the next statement.
    //
    // Strictly ADDITIVE: a record hit returns early, a record miss falls
    // through to the unchanged cache path, so no existing verdict inverts.
    //
    // Residency and row authority are both shared, not re-derived here:
    // `zones::battlefield_residency` is the single authority for "has this
    // object left the battlefield, and does it still exist", and
    // `game_state::terminal_battlefield_departure_row` is the single authority
    // for which ledger row answers for a ceased one (CR 704.5d/e).
    let ceased_departure_row = matches!(
        super::zones::battlefield_residency(state, object_id),
        super::zones::BattlefieldResidency::DepartedCeased
    )
    .then(|| crate::types::game_state::terminal_battlefield_departure_row(state, object_id))
    .flatten();
    if let Some(record) = ceased_departure_row {
        let ctx = super::filter::FilterContext::from_trigger_source(source_context);
        if super::filter::matches_target_filter_on_zone_change_record(state, record, filter, &ctx) {
            return true;
        }
    }
    if state
        .objects
        .get(&object_id)
        .is_none_or(|o| o.zone != Zone::Battlefield)
    {
        if let Some(lki) = state.lki_cache.get(&object_id) {
            let ctx = super::filter::FilterContext::from_trigger_source(source_context);
            return super::filter::matches_target_filter_on_lki_snapshot(
                state, object_id, lki, filter, &ctx,
            );
        }
    }
    false
}

/// [`valid_card_matches`] with the CR 603.10a look-back fallback applied. Use for any
/// trigger whose subject may have left the battlefield before the event is matched.
pub(super) fn valid_card_matches_with_lki(
    trigger: &TriggerDefinition,
    state: &GameState,
    object_id: ObjectId,
    source_context: &TriggerSourceContext,
) -> bool {
    match &trigger.valid_card {
        None => true,
        Some(filter) => subject_filter_matches_with_lki(state, object_id, filter, source_context),
    }
}

/// CR 702.112b: "When [subject] becomes renowned" — fires when Renown
/// resolution gives a permanent the renowned designation.
pub(super) fn match_become_renowned(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    let GameEvent::EffectResolved {
        kind: EffectKind::Renown,
        source_id: renowned_id,
        ..
    } = event
    else {
        return false;
    };

    if let Some(filter) = &trigger.valid_source {
        return target_filter_matches_object(state, *renowned_id, filter, source_context);
    }
    if let Some(filter) = &trigger.valid_card {
        return target_filter_matches_object(state, *renowned_id, filter, source_context);
    }
    *renowned_id == source_id
}

/// CR 701.37b: "When ~ becomes monstrous" — self-trigger only.
/// Fires when EffectResolved::Monstrosity is emitted for this source.
pub(super) fn match_become_monstrous(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    matches!(
        event,
        GameEvent::EffectResolved {
            kind: EffectKind::Monstrosity,
            source_id: sid,
        ..} if *sid == source_id
    )
}

/// CR 708 + CR 701.40b + CR 701.58b: TurnFaceUp fires when a face-down
/// permanent is turned face up. Uses `GameEvent::TurnedFaceUp` emitted by
/// `crate::game::morph::turn_face_up`.
///
/// Filters:
/// - `valid_card` gates the turned-up object (e.g. "a creature", "a permanent").
/// - `valid_target` gates the controller of the turned-up object
///   (e.g. `ControllerRef::You` for "whenever you turn a permanent face up").
pub(super) fn match_turn_face_up(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::TurnedFaceUp {
        object_id, zone, ..
    } = event
    else {
        return false;
    };
    // CR 109.2: only face-down permanents on the battlefield can
    // match "whenever a creature/permanent is turned face up". Cards revealed
    // face up in exile (Clone Shell, The Creation of Avacyn) or in the command
    // zone (Conspiracy hidden agenda) keep emitting `TurnedFaceUp` for their
    // own consumers without firing battlefield triggers.
    let face_up_zone = (*zone).or_else(|| state.objects.get(object_id).map(|o| o.zone));
    if face_up_zone != Some(Zone::Battlefield) {
        return false;
    }
    // CR 603.2a: Filter on the face-up object when a subject filter is present
    // (e.g. "a creature"). No filter → any face-up permanent matches.
    if trigger.valid_card.is_some()
        && !valid_card_matches(trigger, state, *object_id, source_context)
    {
        return false;
    }
    // CR 603.2a: Filter on controller of the face-up object for actor-side
    // forms ("whenever you turn a permanent face up").
    if let Some(ref vt) = trigger.valid_target {
        let Some(flipped_controller) = state.objects.get(object_id).map(|o| o.controller) else {
            return false;
        };
        return player_matches_filter(vt, state, flipped_controller, source_context);
    }
    true
}

/// CR 701.62 + CR 701.62b: ManifestDread fires after a player finishes resolving
/// the "manifest dread" keyword action. Uses `GameEvent::EffectResolved`
/// emitted by `crate::game::effects::manifest_dread`.
///
/// `valid_target` gates the controller performing the action (e.g.
/// `ControllerRef::You` for "whenever you manifest dread").
pub(super) fn match_manifest_dread(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::EffectResolved {
        kind: EffectKind::ManifestDread,
        source_id: triggering_source,
        ..
    } = event
    else {
        return false;
    };
    let Some(actor) = state.objects.get(triggering_source).map(|o| o.controller) else {
        return false;
    };
    if let Some(ref vt) = trigger.valid_target {
        return player_matches_filter(vt, state, actor, source_context);
    }
    true
}

/// CR 732.1a + CR 603.2: "day becomes night" and "night becomes day" refer to the game losing
/// one designation and gaining the other, which is exactly the event
/// `day_night::set_designation` emits with a `previous` designation. A first designation gained
/// from neither (CR 732.1 + CR 702.145d/g) loses nothing and does not match.
pub(super) fn match_day_time_changes(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    _source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    matches!(
        event,
        GameEvent::DayNightChanged {
            previous: Some(_),
            ..
        }
    )
}

/// LeavesBattlefield: fires when the source (or filtered object) leaves the battlefield
/// to any zone. Uses ZoneChanged event with origin = Battlefield.
pub(super) fn match_leaves_battlefield(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::ZoneChanged {
        from, to, record, ..
    } = event
    {
        // CR 603.10a: LeavesBattlefield is a battlefield-origin zone change.
        // Default `origin = None` to Battlefield, matching the legacy matcher.
        let origin = zone_change_origin(trigger, Some(Zone::Battlefield));
        zone_change_clause_matches(
            &origin,
            trigger.destination.as_ref(),
            &trigger.destination_constraint,
            trigger.valid_card.as_ref(),
            from,
            to,
            record,
            source_context,
            state,
        )
    } else {
        false
    }
}

/// BecomesBlocked: fires on blocker declaration or an attacker-side effect event.
pub(super) fn match_becomes_blocked(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    !matching_becomes_blocked_events(event, trigger, source_context, state).is_empty()
}

pub(super) fn matching_becomes_blocked_events(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> Vec<GameEvent> {
    if let Some(threshold) = trigger.blocker_count.as_ref() {
        return matching_blocker_count_events(event, trigger, threshold, source_context, state);
    }
    let blocker_filter = combat_filter(trigger);
    // CR 509.3d: the promoted ByCreature mode carries the per-creature
    // qualifier in its mode even when no narrower valid_target filter exists.
    let per_blocker =
        blocker_filter.is_some() || matches!(trigger.mode, TriggerMode::AttackerBlockedByCreature);
    if let GameEvent::AttackerBecameBlocked { attacker, .. } = event {
        // CR 509.3c/509.3d: this event carries only the first blocked transition,
        // not a blocker identity. Only the bare form fires here; a real entering
        // blocker supplies its own per-creature event separately.
        // `combat_filter` excludes a spurious `TargetFilter::Player` surfaced
        // by the effect-text lowering (e.g.
        // Goblin Cadets' "target opponent gains control"), which is not a real
        // CR 509 blocker filter and must not suppress this bare-form firing.
        if per_blocker {
            return Vec::new();
        }
        let attacker_matches =
            becomes_blocked_attacker_matches(trigger, state, *attacker, source_context);
        return if attacker_matches {
            vec![event.clone()]
        } else {
            Vec::new()
        };
    }
    if let GameEvent::AttackerBecameBlockedByFilteredBlocker { attacker, blocker } = event {
        // CR 509.3d + CR 509.4: an entering blocker triggers only the qualified
        // attacker-side form. The bare form consumes the first-transition event,
        // and the entering creature never fires a blocker-side "blocks" trigger.
        if !per_blocker {
            return Vec::new();
        }
        let attacker_matches =
            becomes_blocked_attacker_matches(trigger, state, *attacker, source_context);
        let blocker_matches = match blocker_filter {
            Some(filter) => target_filter_matches_object(state, *blocker, filter, source_context),
            None => true,
        };
        return if attacker_matches && blocker_matches {
            vec![event.clone()]
        } else {
            Vec::new()
        };
    }
    if let GameEvent::BlockersDeclared { assignments, .. } = event {
        // CR 509.3d: the "becomes blocked by a creature [with quality]" form
        // (carries a `valid_target` blocker filter) triggers once for each
        // matching blocker. CR 509.3c: the bare "becomes blocked" form (no
        // blocker qualifier, `valid_target: None`) triggers only once each combat
        // for the attacker, regardless of how many creatures block it — so the
        // matching assignments are collapsed to a single event per attacker.
        let mut emitted_attackers: Vec<ObjectId> = Vec::new();
        assignments
            .iter()
            .filter_map(|(blocker, attacker)| {
                if !becomes_blocked_attacker_matches(trigger, state, *attacker, source_context) {
                    return None;
                }
                let blocker_matches = match blocker_filter {
                    Some(filter) => {
                        target_filter_matches_object(state, *blocker, filter, source_context)
                    }
                    None => true,
                };
                if !blocker_matches {
                    return None;
                }
                // CR 509.3c: only the first matching blocker fires the bare form.
                if !per_blocker {
                    if emitted_attackers.contains(attacker) {
                        return None;
                    }
                    emitted_attackers.push(*attacker);
                }
                // CR 509.3d: the per-blocker form carries an unambiguous
                // (attacker, blocker) pair so "that creature"/"the other creature"
                // resolution never has to infer orientation.
                // CR 509.3c + CR 608.2k: the bare form's referent is the attacker,
                // so its firing names the attacker and the incarnation that became
                // blocked.
                Some(if per_blocker {
                    GameEvent::AttackerBecameBlockedByFilteredBlocker {
                        attacker: *attacker,
                        blocker: *blocker,
                    }
                } else {
                    GameEvent::AttackerBecameBlocked {
                        attacker: *attacker,
                        // CR 400.7 + CR 608.2k: the incarnation that became blocked.
                        attacker_incarnation: state
                            .objects
                            .get(attacker)
                            .map(|obj| obj.incarnation),
                    }
                })
            })
            .collect()
    } else {
        Vec::new()
    }
}

/// CR 509.3c + CR 508.1b: the attacker-side subject of a `BecomesBlocked`
/// trigger. `valid_card` (or the source itself) names the attacker, and an
/// `attack_target_filter` ("a creature attacking one of your opponents" is
/// `Player`) restricts what it is attacking. Only the type-level match applies
/// here: `valid_target` is this mode's BLOCKER filter, never a defending-player
/// filter, so `attack_target_matches` (which reads it as one) is not used.
fn becomes_blocked_attacker_matches(
    trigger: &TriggerDefinition,
    state: &GameState,
    attacker: ObjectId,
    source_context: &TriggerSourceContext,
) -> bool {
    let subject_matches = if trigger.valid_card.is_some() {
        valid_card_matches(trigger, state, attacker, source_context)
    } else {
        attacker == source_event_subject_id(source_context)
    };
    subject_matches
        && trigger.attack_target_filter.as_ref().is_none_or(|filter| {
            state.combat.as_ref().is_some_and(|combat| {
                combat
                    .attackers
                    .iter()
                    .find(|info| info.object_id == attacker)
                    .is_some_and(|info| attack_target_type_matches(info.attack_target, filter))
            })
        })
}

/// CR 509.3e: the narrowed firing for a blocker-count threshold. The event names
/// the ATTACKER (its referent) and stamps the incarnation that is blocked
/// (CR 400.7). Read while that id is still a current attacker: CR 506.4 removes a
/// departing permanent from combat, so an id still attacking with these
/// blockers is the blocked incarnation. A no-longer-attacking id yields nothing.
fn blocked_attacker_count_firing(state: &GameState, attacker: ObjectId) -> Option<GameEvent> {
    let combat = state.combat.as_ref()?;
    if !combat
        .attackers
        .iter()
        .any(|info| info.object_id == attacker)
    {
        return None;
    }
    let incarnation = state.objects.get(&attacker)?.incarnation;
    Some(GameEvent::AttackerBecameBlocked {
        attacker,
        attacker_incarnation: Some(incarnation),
    })
}

/// CR 509.3e: "Whenever [a creature] becomes blocked by N or more [creatures]"
/// triggers if the creature is blocked by that many matching creatures when
/// blockers are declared; effects that add blockers can also cause it to
/// trigger. It fires once per attacker per crossing, never per blocker, and the
/// count is part of the trigger event: it is not rechecked on resolution.
fn matching_blocker_count_events(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    threshold: &BlockerCountThreshold,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> Vec<GameEvent> {
    // Fail closed on shapes the parser never emits: a zero threshold, a
    // batched definition (the count form fires per attacker, CR 509.3e), or a
    // second per-blocker filter alongside the threshold.
    if threshold.minimum == 0 || trigger.batched || combat_filter(trigger).is_some() {
        return Vec::new();
    }
    let minimum = threshold.minimum as usize;
    // CR 509.3f: a blocker's characteristics count as they are when it becomes
    // a blocking creature, which is when this matcher runs for its event.
    let counts = |blocker: ObjectId| {
        threshold.blocker.as_ref().is_none_or(|filter| {
            target_filter_matches_object(state, blocker, filter, source_context)
        })
    };
    match event {
        GameEvent::BlockersDeclared { assignments, .. } => {
            let mut attackers: Vec<ObjectId> = Vec::new();
            for (_, attacker) in assignments {
                if !attackers.contains(attacker) {
                    attackers.push(*attacker);
                }
            }
            attackers
                .into_iter()
                .filter(|attacker| {
                    becomes_blocked_attacker_matches(trigger, state, *attacker, source_context)
                })
                .filter(|attacker| {
                    assignments
                        .iter()
                        .filter(|(blocker, blocked)| blocked == attacker && counts(*blocker))
                        .count()
                        >= minimum
                })
                .filter_map(|attacker| blocked_attacker_count_firing(state, attacker))
                .collect()
        }
        GameEvent::AttackerBecameBlockedByFilteredBlocker { attacker, blocker } => {
            // CR 509.3e + CR 509.3f: a blocker-filtered threshold fires only at
            // declaration. Deciding whether an added blocker is the crossing
            // needs each earlier blocker's characteristics as of the moment it
            // blocked, which combat does not record; fail closed instead.
            if threshold.blocker.is_some()
                || !becomes_blocked_attacker_matches(trigger, state, *attacker, source_context)
            {
                return Vec::new();
            }
            // CR 509.3e: the added blocker crosses the threshold when the
            // blockers ahead of it in the assignment order fall short and it
            // reaches it. Reading its position (not the live total) fires
            // simultaneous entrants exactly once.
            let position = state.combat.as_ref().and_then(|combat| {
                combat
                    .blocker_assignments
                    .get(attacker)
                    .and_then(|blockers| blockers.iter().position(|id| id == blocker))
            });
            match position {
                Some(before) if before < minimum && before + 1 >= minimum => {
                    blocked_attacker_count_firing(state, *attacker)
                        .into_iter()
                        .collect()
                }
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

/// DamageReceived: fires when a scoped recipient is dealt damage.
/// Uses `GameEvent::DamageDealt` but checks the *recipient* (not the damage
/// source) against the trigger.
///
/// Object-recipient patterns (`TargetRef::Object`):
/// - `valid_card: None` or `SelfRef` — "Whenever ~ is dealt damage" (Enrage,
///   Body of Knowledge). The trigger source must be the damaged object.
/// - `valid_card: Typed / AttachedTo / …` — observer triggers on another
///   permanent ("Whenever a creature is dealt damage", "Whenever enchanted
///   creature is dealt damage"). The damaged object must match `valid_card`
///   relative to the trigger source.
///
/// Player-recipient patterns (`TargetRef::Player`):
/// - `valid_target` scopes the damaged player ("Whenever you're dealt damage").
///   Object-scoped triggers (`valid_card` set) must not fire on player damage.
///
/// `valid_source` optionally scopes the damage source for either recipient shape.
pub(super) fn match_damage_received(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::DamageDealt { amount, .. } = event else {
        return false;
    };
    if !damage_received_filters_match(event, trigger, source_context, state) {
        return false;
    }
    // CR 603.2 + CR 120.1: per-event amount threshold — UNCHANGED for every
    // caller, including the delayed-trigger seams (`delayed_trigger_event_with_index`
    // in `game/triggers.rs`) that consume this verdict directly with no batch
    // fold available. `DamageAmountThreshold::scope` deliberately does NOT relax
    // this: a `WholeEvent` threshold reaching a single-event consumer is still
    // honored per event. The whole-event relaxation lives solely in
    // `game/triggers.rs`, which is the only seam that has the batch to sum.
    // An amount past i32::MAX reads as i32::MAX.
    trigger.damage_amount.is_none_or(|t| {
        t.comparator.evaluate(
            crate::game::arithmetic::u32_to_i32_saturating(*amount),
            crate::game::arithmetic::u32_to_i32_saturating(t.threshold),
        )
    })
}

/// CR 120.1 + CR 120.2a/b + CR 120.3: the non-threshold half of
/// `match_damage_received` — event shape, kind filter, recipient scoping
/// (`TargetRef::Object` vs `Player`), and `valid_source`. Split out so the
/// whole-event aggregation path in `game/triggers.rs` can apply every filter
/// EXCEPT the amount threshold, which for `DamageAmountScope::WholeEvent` is a
/// property of the summed batch and cannot be decided per event (CR 120.4b).
///
/// The signature is deliberately `TriggerMatcher` (`game/triggers.rs`) so it
/// drops into `candidate_passes_batched_filters`'s existing `matcher` slot with
/// no change to that shared helper.
pub(super) fn damage_received_filters_match(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    if let GameEvent::DamageDealt {
        target,
        is_combat,
        amount,
        source_id: damagesource_id,
        source_incarnation,
        ..
    } = event
    {
        // CR 603.2 + CR 120.1: the source qualifier ("dealt damage by a red
        // instant or sorcery spell you control") describes this damage event's
        // source.
        let damage = DamageEventSource {
            source_id: *damagesource_id,
            source_incarnation: *source_incarnation,
            target,
            amount: *amount,
            is_combat: *is_combat,
        };
        match trigger.damage_kind {
            DamageKindFilter::Any => {}
            DamageKindFilter::CombatOnly if !is_combat => return false,
            DamageKindFilter::NoncombatOnly if *is_combat => return false,
            DamageKindFilter::CombatOnly | DamageKindFilter::NoncombatOnly => {}
        }
        match target {
            TargetRef::Object(target_id) => {
                // CR 120.3: Player-scoped triggers ("you're dealt damage") must not
                // fire when the trigger source object takes damage.
                if trigger.valid_card.is_none() && trigger.valid_target.is_some() {
                    return false;
                }
                // CR 120.3 + CR 603.2: Self-scoped vs observer-scoped recipients.
                let recipient_matches = match &trigger.valid_card {
                    None | Some(TargetFilter::SelfRef) => *target_id == source_id,
                    // Degraded parser fallback — never widen to "any object".
                    Some(TargetFilter::Any) => *target_id == source_id,
                    Some(filter) => {
                        target_filter_matches_object(state, *target_id, filter, source_context)
                    }
                };
                recipient_matches
                    && valid_damage_source_matches(trigger, state, damage, source_context)
            }
            TargetRef::Player(pid) => {
                // CR 120.3: Object-scoped triggers ("~ is dealt damage", Enrage) must
                // not fire when the controller takes damage.
                if trigger.valid_card.is_some() {
                    return false;
                }
                // Player target: check the damaged player matches valid_target
                // (e.g., "you" → Controller) and optionally that the damage
                // source matches valid_source. CR 120.1 + CR 120.3.
                if !valid_player_matches(trigger, state, *pid, source_context) {
                    return false;
                }
                valid_damage_source_matches(trigger, state, damage, source_context)
            }
        }
    } else {
        false
    }
}

/// CR 615.13: "Some triggered abilities trigger when damage that would be dealt
/// is prevented. Such an ability triggers each time a prevention effect is
/// applied to one or more simultaneous damage events and prevents some or all of
/// that damage."
///
/// CR 603.2c: "An ability triggers only once each time its trigger event
/// occurs." The "once" in `DamagePreventedOnce` is therefore a property of the
/// EVENT STREAM, not of this predicate: every simultaneous batch emits ONE
/// aggregate `DamagePrevented` per shield per simultaneous batch — combat or
/// noncombat (`EachSourceDealsDamage`) — via
/// `combat_damage.rs::fire_batch_prevention_riders`; only genuinely
/// sequential damage emits one per event. This matcher MUST stay a pure
/// per-event predicate — adding dedup or a once-per-turn latch here would
/// double-count the abstraction and break the CR 510.4 first-strike case, where
/// two combat damage steps are two separate applications and must produce two
/// triggers.
///
/// CR 120.3: recipient scoping mirrors `damage_received_filters_match` — a
/// player-scoped trigger ("dealt to you") must not fire when the source object
/// is the recipient, and vice versa.
///
/// `trigger.damage_kind` and `trigger.valid_source` are consulted only as a
/// refusal: `GameEvent::DamagePrevented` carries no combat flag a rule may
/// read (`is_combat` and `hits` are display only) and its `source_id` can name
/// the dealer, the shield host or a sentinel, so a kind qualifier or source filter
/// cannot be honored on this event and the def stays silent. The parser
/// refuses those phrasings rather than accepting the text and dropping the
/// qualifier; this matcher extends the same honesty to typed defs.
pub(super) fn match_damage_prevented(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::DamagePrevented {
        source_id: damage_source_id,
        target,
        amount,
        ..
    } = event
    else {
        return false;
    };
    // CR 615.13: "... and prevents some or all of that damage" — a zero-prevention
    // application is not a trigger event.
    if *amount == 0 {
        return false;
    }
    // CR 615.13 (Matt M5): qualifier-bearing defs never fire — the event
    // carries no rules-readable combat flag and may name the shield host instead of
    // the damage source, so neither qualifier has a true reading. Shared authority
    // with the three coverage gates (see `TriggerDefinition::
    // unsupported_damage_prevention_qualifiers`).
    if trigger.unsupported_damage_prevention_qualifiers() {
        return false;
    }
    let source_id = source_event_subject_id(source_context);
    match target {
        TargetRef::Object(target_id) => {
            // CR 120.3: player-scoped triggers ("damage dealt to you is prevented")
            // must not fire when an object is the recipient.
            if trigger.valid_card.is_none() && trigger.valid_target.is_some() {
                return false;
            }
            let recipient_matches = match &trigger.valid_card {
                None | Some(TargetFilter::SelfRef) => *target_id == source_id,
                // Degraded parser fallback — never widen to "any object".
                Some(TargetFilter::Any) => *target_id == source_id,
                Some(filter) => {
                    target_filter_matches_object(state, *target_id, filter, source_context)
                }
            };
            recipient_matches
                && valid_source_matches(trigger, state, *damage_source_id, source_context)
        }
        TargetRef::Player(pid) => {
            // CR 120.3: object-scoped triggers must not fire on player damage.
            if trigger.valid_card.is_some() {
                return false;
            }
            valid_player_matches(trigger, state, *pid, source_context)
                && valid_source_matches(trigger, state, *damage_source_id, source_context)
        }
    }
}

/// CR 120.10: ExcessDamage — fires when the trigger source deals excess damage to a permanent.
///
/// Intentionally ignores `trigger.damage_amount`: that field gates on the raw
/// dealt `amount`, while excess-damage triggers semantically gate on the
/// `excess` field (the portion beyond lethal/loyalty/defense). No printed card
/// composes these two thresholds, and the parser does not emit
/// `damage_amount` on `ExcessDamage` modes.
pub(super) fn match_excess_damage(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    matches!(event, GameEvent::DamageDealt { source_id: src, excess, .. }
        if *excess > 0 && *src == source_id)
}

/// CR 120.10: ExcessDamageAll — fires when any source deals excess damage to a
/// permanent or player matching the trigger's `valid_card` / `valid_target` filters.
///
/// See `match_excess_damage` for why `trigger.damage_amount` is not consulted.
pub(super) fn match_excess_damage_all(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::DamageDealt {
        target,
        is_combat,
        excess,
        ..
    } = event
    {
        if *excess == 0 {
            return false;
        }
        match trigger.damage_kind {
            DamageKindFilter::Any => {}
            DamageKindFilter::CombatOnly if !is_combat => return false,
            DamageKindFilter::NoncombatOnly if *is_combat => return false,
            DamageKindFilter::CombatOnly | DamageKindFilter::NoncombatOnly => {}
        }
        match target {
            TargetRef::Object(target_id) => {
                if trigger.valid_card.is_none() && trigger.valid_target.is_some() {
                    return false;
                }
                if trigger.valid_card.is_some() {
                    valid_card_matches(trigger, state, *target_id, source_context)
                } else {
                    true
                }
            }
            TargetRef::Player(pid) => {
                if trigger.valid_card.is_some() {
                    return false;
                }
                if trigger.valid_target.is_some() {
                    valid_player_matches(trigger, state, *pid, source_context)
                } else {
                    true
                }
            }
        }
    } else {
        false
    }
}

/// YouAttack: fires when a player declares attackers matching the trigger's
/// player-scope filter AND attacker-type filter.
///
/// CR 805.10a + CR 805.10b: each player on the active team is an attacking
/// player, and the team declares ONE combined attack, so a declaration has no
/// single "common controller" to test. The player-scope gate (`valid_target`)
/// is therefore decided PER ATTACKER, from that attacker's own controller:
/// `Some(filter)` checks that controller against the filter (e.g.
/// `ControllerRef::Opponent` for "another player attacks").
///
/// CR 805.10a: `valid_target == Player` is the permissive per-attacker
/// pass-through — the trigger's subject does not scope the attacking player, so
/// every attacking player qualifies — and it carries no attacked-target
/// narrowing (that lives solely in `attack_target_filter`, CR 508.3e).
///
/// CR 508.3e + CR 109.5: with no `valid_target`, "you attack" means the attacker
/// is controlled by the source's controller — CR 508.3e's "one or more creatures
/// the first player controls are declared as attackers attacking the second
/// player", with "you" resolved by CR 109.5. That stays per-player under shared
/// team turns: CR 805.10a makes every active-team player an attacking player and
/// CR 805.10b lets one declaration hold both teammates' creatures, but the
/// condition names the creatures ONE player controls, so a teammate's creature
/// does not satisfy this controller's "you attack". (CR 805.10c points the same
/// way but does none of this work: CR 508.3e's condition contains no reference to
/// "an attacking player", and CR 805.10a makes a player an attacking player with
/// no attackers at all.) The permissive `Player` pass-through above belongs to
/// unscoped subjects, and to attachment-relation subjects whose attacker may be
/// opponent-controlled; for the unscoped heads the event is the team's one
/// combined attack (CR 805.10b).
///
/// CR 506.2 + CR 603.2c: `trigger.valid_card` filters which declared attackers
/// are eligible: an attacker counts only if it passes BOTH the player-scope gate
/// and the type filter. With no `valid_card`, any attacker passes the type gate.
/// This matcher admits the event when at least one attacker is eligible; how many
/// must qualify is the trigger's own event condition (e.g. Argent Dais's "two or
/// more creatures attack"), checked separately (CR 603.2).
pub(super) fn match_you_attack(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    !matching_you_attack_pairs(event, trigger, source_context, state).is_empty()
}

/// CR 508.3d + CR 509.1h: Batched "one or more [creatures] attack [you] and
/// aren't blocked" triggers. Fires on `BlockersDeclared` when at least one
/// attacker matching the trigger's filters was not assigned blockers.
pub(super) fn match_you_attack_unblocked(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    !matching_you_attack_unblocked_pairs(event, trigger, source_context, state).is_empty()
}

pub(super) fn matching_you_attack_unblocked_pairs(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> Vec<(ObjectId, crate::game::combat::AttackTarget)> {
    let GameEvent::BlockersDeclared { .. } = event else {
        return Vec::new();
    };
    let Some(combat) = state.combat.as_ref() else {
        return Vec::new();
    };
    if combat.attackers.is_empty() {
        return Vec::new();
    }

    combat
        .attackers
        .iter()
        .filter(|attacker| !attacker.blocked)
        .filter_map(|attacker| {
            if trigger.valid_card.as_ref().is_some_and(|filter| {
                !target_filter_matches_object(state, attacker.object_id, filter, source_context)
            }) {
                return None;
            }
            if trigger
                .attack_target_filter
                .as_ref()
                .is_some_and(|filter| !attack_target_type_matches(attacker.attack_target, filter))
            {
                return None;
            }
            if trigger.valid_target.is_some() {
                let defending_player = crate::game::combat::defending_player_for_target_or(
                    state,
                    attacker.attack_target,
                    attacker.defending_player,
                );
                if !valid_player_matches(trigger, state, defending_player, source_context) {
                    return None;
                }
            }
            Some((attacker.object_id, attacker.attack_target))
        })
        .collect()
}

pub(super) fn matching_you_attack_pairs(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> Vec<(ObjectId, crate::game::combat::AttackTarget)> {
    let GameEvent::AttackersDeclared {
        attacker_ids,
        defending_player,
        attacks,
        ..
    } = event
    else {
        return Vec::new();
    };
    if attacker_ids.is_empty() {
        return Vec::new();
    }
    // CR 805.10a + CR 805.10b: each player on the active team is an attacking
    // player and the team declares one combined attack, so the acting-player gate
    // is decided PER ATTACKER from that attacker's own controller (CR 109.5:
    // "you" is the source's controller). Reading the declaration's first
    // attacker instead let a teammate's creature satisfy "you attack" and let
    // submission order decide whether the trigger fired.
    let source_controller = source_context.source_read(state).controller();

    attacker_ids
        .iter()
        .filter_map(|id| {
            // CR 506.2 + CR 109.5 + CR 805.10a: the player-scope gate
            // (valid_target), decided from the attacker's own controller. No filter
            // ⇒ CR 508.3e own-controller semantics.
            let controller = state.objects.get(id)?.controller;
            let player_ok = match trigger.valid_target.as_ref() {
                // CR 506.2 + CR 303.4b: `valid_target == Player` is purely the permissive
                // attacking-player pass-through (any attacking player) and carries NO
                // attack-target narrowing — that lives solely in `attack_target_filter`.
                // Used by attachment-relation triggers ("enchanted by an Aura you control
                // attack") whose enchanted (CR 303.4b) or equipped (CR 301.5a) attacker
                // may be opponent-controlled,
                // and (CR 603.2 + CR 506.2) by unscoped subject-led triggers ("whenever one
                // or more creatures attack") that watch every attacking player.
                Some(TargetFilter::Player) => true,
                Some(_) => valid_player_matches(trigger, state, controller, source_context),
                // CR 508.3e + CR 109.5: "you" is the source's controller — CR 508.3e's
                // own "creatures the first player controls" — which during combat is
                // the attacking player (CR 506.2).
                None => controller == source_controller,
            };
            if !player_ok {
                return None;
            }
            if trigger.valid_card.as_ref().is_some_and(|filter| {
                !target_filter_matches_object(state, *id, filter, source_context)
            }) {
                return None;
            }
            let target = attacks
                .iter()
                .find_map(|(attacker_id, target)| (*attacker_id == *id).then_some(*target))
                .unwrap_or(crate::game::combat::AttackTarget::Player(*defending_player));
            // CR 508.3a: attacked-target narrowing ("attacks a player/planeswalker/
            // battle") lives solely in `attack_target_filter`; `valid_target` carries
            // only attacking-player scope (CR 506.2), mirroring
            // `matching_you_attack_unblocked_pairs`.
            if trigger
                .attack_target_filter
                .as_ref()
                .is_some_and(|filter| !attack_target_type_matches(target, filter))
            {
                return None;
            }
            Some((*id, target))
        })
        .collect()
}

/// CR 508.3e: true when a `YouAttack` trigger names `[another player]` — the
/// "Whenever [a player] attacks [another player], . . ." form — and therefore
/// binds ONE attacked player per firing rather than the whole declaration.
///
/// The player-typed `attack_target_filter` variants are exactly the CR 508.3e
/// slot. `Planeswalker` / `Battle` / `PlayerOrPlaneswalker` are deliberately
/// excluded: CR 508.3e names a player and explicitly does not trigger on
/// planeswalker or battle attacks, so a mixed or permanent-directed object is a
/// different grammar whose per-firing referent is a permanent, not a player.
pub(super) fn you_attack_binds_attacked_player(trig_def: &TriggerDefinition) -> bool {
    matches!(
        trig_def.attack_target_filter,
        Some(
            crate::types::triggers::AttackTargetFilter::Player
                | crate::types::triggers::AttackTargetFilter::Monarch
        )
    )
}

/// CR 508.3e + CR 508.5a: split one attack declaration into a synthesized
/// `AttackersDeclared` per DISTINCT attacked player, each carrying only that
/// player's attackers and naming that player as the event's `defending_player`.
///
/// This is the per-firing binding channel for "Whenever you attack a player".
/// It is the same mechanism `matching_attack_events` already uses for the CR
/// 508.3a / 508.3b / 508.3d attack families — a narrowed event per firing —
/// rather than a new binding concept, so every downstream reader of the
/// resolution context (target enumeration, the "attacking that player" anaphor,
/// token entry) sees one unambiguous attacked player without any of them
/// needing to know which trigger family produced it.
///
/// Grouping (not one event per attacker) is what CR 508.3e requires: the
/// trigger fires once per attacked PLAYER no matter how many creatures attacked
/// that player, so each firing must still see that player's whole attacker set
/// for "creatures you control attacking that player" to enumerate correctly.
/// First-seen order is preserved so firing order follows declaration order.
pub(super) fn matching_you_attack_events_by_attacked_player(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> Vec<GameEvent> {
    let GameEvent::AttackersDeclared {
        defending_player,
        declaration_records,
        ..
    } = event
    else {
        return Vec::new();
    };

    let mut groups: Vec<(PlayerId, Vec<(ObjectId, crate::game::combat::AttackTarget)>)> =
        Vec::new();
    for (attacker, target) in matching_you_attack_pairs(event, trigger, source_context, state) {
        // CR 508.5a + CR 310.9d: resolve the attacked object to the one player
        // it answers for (planeswalker → controller, battle → protector) so a
        // mixed declaration still groups by player identity.
        let attacked =
            crate::game::combat::defending_player_for_target_or(state, target, *defending_player);
        match groups.iter_mut().find(|(player, _)| *player == attacked) {
            Some((_, attacks)) => attacks.push((attacker, target)),
            None => groups.push((attacked, vec![(attacker, target)])),
        }
    }

    groups
        .into_iter()
        .map(|(attacked, attacks)| GameEvent::AttackersDeclared {
            attacker_ids: attacks.iter().map(|(id, _)| *id).collect(),
            defending_player: attacked,
            attacks,
            declaration_records: declaration_records.clone(),
        })
        .collect()
}

/// CR 726.1: Matches when a player becomes the monarch.
/// Fires for "when you become the monarch" / "whenever a player becomes the monarch".
pub(super) fn match_become_monarch(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::MonarchChanged { player_id } = event {
        valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

///// CR 706: Match die roll events.
pub(super) fn match_rolled_die(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::DieRolled {
        player_id,
        sides,
        result,
        ..
    } = event
    {
        if trigger.die_sides.is_some_and(|required| required != *sides) {
            return false;
        }
        // CR 706.2: result-face filter. CR 706.7: a planar (non-numeric) roll has
        // result == None and never satisfies a numeric filter; a None filter is unaffected.
        if let Some(filter) = &trigger.die_result {
            let Some(rolled) = *result else {
                return false;
            };
            if !filter.matches(rolled) {
                return false;
            }
        }
        valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

/// CR 705: Match coin flip events.
pub(super) fn match_flipped_coin(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::CoinFlipped {
        player_id,
        won,
        reading,
    } = event
    {
        // CR 705.2: An uncalled flip without an indicated result can match
        // the occurrence, but matches neither a win nor a loss.
        trigger
            .coin_flip_result
            .is_none_or(|required| flip_result(*won, *reading) == Some(required))
            && valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

/// CR 701.54d: Match "the Ring tempts you" events.
pub(super) fn match_ring_tempts_you(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::RingTemptsYou { player_id, .. } = event {
        // The trigger fires for the controller of the source that has this trigger.
        *player_id == source_context.source_read(state).controller()
    } else {
        false
    }
}

/// CR 701.30b-c: Match clash events.
/// Fires when a clash occurs and either clashing player matches `valid_target`.
/// "Whenever you clash" sets `valid_target = Controller`; a generic "whenever
/// a player clashes" leaves `valid_target` unset to match any clash.
///
/// CR 701.30d + CR 603.4: when the trigger carries a required clash outcome
/// (`clash_result`, set for "...and win" cards like Sylvan Echoes), the win
/// requirement is checked HERE, when the event occurs — so a lost or tied clash
/// never creates a pending (no-op) trigger. The outcome is resolved from the
/// ability's controller's perspective via `ClashResult::for_player`, the same
/// source of truth used by resolution-time "if you won" gating
/// (`event_outcome_was_won_by_controller`), so matching and resolution agree.
pub(super) fn match_clash(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::Clash {
        controller,
        opponent,
        result,
        ..
    } = event
    else {
        return false;
    };
    // Either clashing player must satisfy `valid_target` ("you clash" → the
    // source's controller; a bare "a player clashes" → any player).
    if !(valid_player_matches(trigger, state, *controller, source_context)
        || valid_player_matches(trigger, state, *opponent, source_context))
    {
        return false;
    }
    // CR 701.30d: an "...and win" trigger only fires when the ABILITY's
    // controller won the clash. `None` (plain "you clash") fires on any outcome.
    if let Some(required) = trigger.clash_result {
        let ability_controller = source_context.source_read(state).controller();
        if result.for_player(*controller, *opponent, ability_controller) != Some(required) {
            return false;
        }
    }
    true
}

/// CR 701.38: Match vote-resolved events.
/// "Whenever players finish voting" fires once when all votes for a vote
/// instruction have been cast and tallied.
pub(super) fn match_vote_resolved(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    _source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    matches!(event, GameEvent::VoteResolved { .. })
}

/// Digital-only Specialize: "When ~ specializes" triggers.
pub(super) fn match_specializes(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    if let GameEvent::Specialized { object_id, .. } = event {
        *object_id == source_id && valid_card_matches(trigger, state, source_id, source_context)
    } else {
        false
    }
}

/// CR 702.140c-d + CR 731.2: "Whenever this creature mutates" (and the rarer
/// "whenever a creature you own mutates"). Fires on a `Mutated` event. The merged
/// permanent keeps the target creature's `ObjectId` (CR 731.2c), so the
/// self-referential case matches when `merged_id == source_id`. A `valid_card`
/// filter (when present) restricts which mutating permanent triggers the ability.
///
/// Phase 1: the event is observable and the matcher is real; downstream
/// condition handling for "whenever a creature mutates" (CR 702.140d reflexive
/// effects beyond the merge itself) is deferred — no Phase-1 card needs it.
pub(super) fn match_mutates(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    if let GameEvent::Mutated { merged_id, .. } = event {
        // CR 731.2c: the merged permanent IS the source for "this creature
        // mutates"; the `valid_card` filter generalizes to "a creature mutates".
        *merged_id == source_id || valid_card_matches(trigger, state, *merged_id, source_context)
    } else {
        false
    }
}

/// CR 701.52a + CR 702.159a: Visit ability on an Attraction permanent.
pub(super) fn match_visit_attraction(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    if let GameEvent::AttractionVisited {
        player_id,
        attraction_id,
        ..
    } = event
    {
        *attraction_id == source_id
            && valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

pub(super) fn match_crank_contraption(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    if let GameEvent::ContraptionCranked {
        player_id,
        contraption_id,
        ..
    } = event
    {
        *contraption_id == source_id
            && valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

/// CR 309.7: Match dungeon completion events.
pub(super) fn match_dungeon_completed(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::DungeonCompleted { player_id, .. } = event {
        valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

/// CR 311.7 / CR 901.9b: "Whenever chaos ensues" — fires for the plane whose
/// chaos ability is the source (the active face-up plane).
pub(super) fn match_chaos_ensues(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    matches!(event, GameEvent::ChaosEnsued { plane_id } if *plane_id == source_id)
}

/// CR 701.31 / CR 701.31d / CR 312.5 / CR 901.11: unified planeswalk trigger
/// matcher for every `PlaneswalkRole`. All planeswalk triggers fire on the same
/// `GameEvent::Planeswalked` and share the same player-validity check
/// (`valid_player_matches`); the role read off the trigger's own mode decides
/// which endpoint the source must bind to:
///   * `From` — "whenever you planeswalk away from [this plane]": source is the
///     plane/phenomenon walked away from (`from` endpoint).
///   * `To`   — "when you encounter / planeswalk to [this card]": source is the
///     plane/phenomenon turned face up (`to` endpoint).
///   * `Any`  — "whenever a player planeswalks" (source-independent, e.g. The
///     Doctor's Childhood Barn's delayed phase-in): no endpoint constraint.
///
/// The default (`valid_target: None`) `TriggerDefinition` matches every player;
/// `valid_player_matches` narrows it if a player filter is ever attached.
pub(super) fn match_planeswalked(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    // The registry only routes `Planeswalked { role }` triggers here, but read
    // the role defensively rather than assume it.
    let TriggerMode::Planeswalked { role } = &trigger.mode else {
        return false;
    };
    let GameEvent::Planeswalked {
        player_id,
        from,
        to,
    } = event
    else {
        return false;
    };
    let endpoint_matches = match role {
        PlaneswalkRole::From => *from == Some(source_id),
        PlaneswalkRole::To => *to == Some(source_id),
        PlaneswalkRole::Any => true,
    };
    endpoint_matches && valid_player_matches(trigger, state, *player_id, source_context)
}

/// CR 904.9 / CR 701.32b: "When you set this scheme in motion" — fires for the
/// scheme set in motion; "you" resolves to the archenemy via the scheme's
/// controller (stamped in `archenemy::set_in_motion`).
///
/// Watching form (My Laughter Echoes: "whenever you set a non-ongoing scheme
/// in motion") — when `valid_card` is set (self-triggers never set it), the
/// trigger fires for any set-in-motion event whose scheme passes the filter,
/// mirroring `ChangesZone`: no source-identity check, so the filter alone
/// decides self-inclusion (Laughter Echoes' own ongoing scheme fails its own
/// `NotSupertype{Ongoing}` leg).
pub(super) fn match_set_in_motion(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    match event {
        GameEvent::SchemeSetInMotion {
            scheme_id,
            player_id,
        } if valid_player_matches(trigger, state, *player_id, source_context) => {
            match &trigger.valid_card {
                // Self form: the event names this scheme.
                None => *scheme_id == source_id,
                // Watching form: the event names a scheme passing the filter.
                Some(_) => valid_card_matches(trigger, state, *scheme_id, source_context),
            }
        }
        _ => false,
    }
}

/// CR 701.33b: "When you abandon this scheme" — fires for the abandoned scheme.
pub(super) fn match_abandoned(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    matches!(event, GameEvent::SchemeAbandoned { scheme_id, player_id }
        if *scheme_id == source_id
        && valid_player_matches(trigger, state, *player_id, source_context))
}

/// CR 104.3a: "Whenever a player loses the game" — fires when any player's
/// loss event is recorded. The `valid_target` filter (if set) restricts
/// which player's loss triggers the ability. Cards: Withengar Unbound,
/// Ramses Assassin Lord, Blood Tyrant.
pub(super) fn match_loses_game(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::PlayerLost { player_id, .. } = event {
        valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

/// CR 309.4c: Match room entry events.
pub(super) fn match_room_entered(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::RoomEntered { player_id, .. } = event {
        valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

/// CR 709.5h: Match a Room door becoming unlocked.
pub(super) fn match_unlock_door(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    if let GameEvent::RoomDoorUnlocked {
        player_id,
        object_id,
        door,
        ..
    } = event
    {
        // CR 709.5h: an unlock ability triggers when ITS half gets the
        // designation — a door-stamped trigger fires only for its own door's
        // event (Moldering Gym's search must not re-fire when Weight Room
        // unlocks). `None` (non-Room shapes, hand-built data) keeps the
        // door-blind legacy match.
        *object_id == source_id
            && trigger.room_door.is_none_or(|stamped| stamped == *door)
            && valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

/// CR 709.5i: Match a Room permanent becoming fully unlocked.
pub(super) fn match_fully_unlock(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    if let GameEvent::RoomDoorUnlocked {
        player_id,
        object_id,
        fully_unlocked: true,
        ..
    } = event
    {
        let card_matches = if trigger.valid_card.is_some() {
            valid_card_matches(trigger, state, *object_id, source_context)
        } else {
            *object_id == source_id
        };
        card_matches && valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

/// CR 702.170c-d: Match "when this card becomes plotted" while the source is in exile.
pub(super) fn match_becomes_plotted(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    if let GameEvent::BecomesPlotted {
        object_id,
        player_id,
    } = event
    {
        *object_id == source_id && valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

/// CR 727.2: Match "takes the initiative" events.
pub(super) fn match_takes_initiative(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::InitiativeTaken { player_id } = event {
        valid_player_matches(trigger, state, *player_id, source_context)
    } else {
        false
    }
}

/// CR 702.49a: Matches when a player activates a ninjutsu-family ability.
/// The trigger fires for the controller of the trigger source when they activate
/// any ninjutsu variant (ninjutsu, commander ninjutsu, sneak).
pub(super) fn match_ninjutsu_activated(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::NinjutsuActivated { player_id, .. } = event {
        // Fire when the ninjutsu was activated by the trigger source's controller
        source_context.source_read(state).controller() == *player_id
    } else {
        false
    }
}

/// CR 702.107a + CR 702.142b + CR 702.177a + CR 603.2: Matches when a player activates
/// a keyword ability whose `AbilityTag` matches the trigger's `KeywordAbilityActivated` tag.
/// `valid_card` scopes source-specific forms like "~'s outlast ability"; generic forms
/// like "an exhaust ability" intentionally match any matching activation by the controller.
pub(super) fn match_keyword_ability_activated(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let TriggerMode::KeywordAbilityActivated(ref tag) = trigger.mode else {
        return false;
    };
    if let GameEvent::KeywordAbilityActivated {
        ability_tag,
        player_id,
        source_id: activated_id,
        ..
    } = event
    {
        ability_tag == tag
            && valid_card_matches(trigger, state, *activated_id, source_context)
            && source_context.source_read(state).controller() == *player_id
    } else {
        false
    }
}

/// CR 602.2b + CR 603.2 + CR 605.3: Matches when any player activates an
/// activated ability — stack-using abilities and mana abilities alike (CR 605.3);
/// a "that isn't a mana ability" qualifier is the trigger's
/// `TriggerCondition::ActivatedAbilityIsNonMana`, checked against the event's
/// `kind`. Player scope is filtered via `trigger.valid_target` (e.g. "an
/// opponent" → `ControllerRef::Opponent` against the activating player); when no
/// `valid_target` is set, the trigger fires for every player (Burning-Tree
/// Shaman). The activated source is filtered by `valid_card` through
/// [`activated_source_matches`].
pub(super) fn match_ability_activated(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::AbilityActivated {
        player_id,
        source_id: activated_id,
        departed_source_lki,
        trigger_state,
        activation_cost,
        ..
    } = event
    else {
        return false;
    };
    // CR 603.10 + CR 603.2c: a mana activation's triggers were collected at its
    // boundary, and an ability triggers only once per occurrence; every later
    // collector (live scan, cost ledger, delayed match) refuses it.
    if !trigger_state.is_pending() {
        return false;
    }
    if !valid_player_matches(trigger, state, *player_id, source_context) {
        return false;
    }
    activated_source_matches(
        trigger,
        state,
        *activated_id,
        *player_id,
        departed_source_lki.as_deref(),
        activation_cost,
        source_context,
    )
}

/// CR 113.7 + CR 602.2a + CR 603.10: Does the source of an activated ability
/// match the trigger's `valid_card`?
///
/// * "they" / "that player" in the source phrase ("an artifact they control")
///   is the activating player (CR 602.2a), bound from the EVENT by lowering
///   `ControllerRef::TriggeringPlayer` to `ControllerRef::SpecificPlayer` —
///   never from `state.current_trigger_event`, which can name an enclosing
///   trigger when a mana ability is activated mid-resolution.
/// * A source a cost moved off the battlefield (a sacrificed Treasure) answers
///   from its last known information (CR 113.7 + CR 113.7a): characteristics and
///   controller. Its attachment relationships are NOT carried over: after all
///   costs are paid, nothing is attached to an object that left, so an "ability
///   of equipped creature" trigger does not fire when the creature was
///   sacrificed to pay the cost (Illusionist's Bracers ruling). The snapshot is
///   copied, so the event itself keeps its full record.
/// * "an ability with {X} in its activation cost" is a fact of THIS activation
///   (CR 602.1a), answered from the cost the event carries — bound before
///   payment, never re-read from the source, the stack or
///   `pending_activations`. It is bound into the filter identically before both
///   branches (live and departed), so a source a cost moved still answers from
///   its own activation. CR 605.3: mana activations are answered alike; CR
///   107.3k: each activation's own cost answers for it.
fn activated_source_matches(
    trigger: &TriggerDefinition,
    state: &GameState,
    activated_id: ObjectId,
    activator: PlayerId,
    departed_source_lki: Option<&crate::types::game_state::LKISnapshot>,
    activation_cost: &BoundActivationCost,
    source_context: &TriggerSourceContext,
) -> bool {
    let Some(filter) = activation_valid_card(trigger, activation_cost, |filter| {
        bind_triggering_player_controller(filter, activator)
    }) else {
        return true;
    };
    match departed_source_lki {
        Some(lki) => {
            let mut post_cost = lki.clone();
            post_cost.attachments.clear();
            let ctx = super::filter::FilterContext::from_trigger_source(source_context);
            super::filter::matches_target_filter_on_departed_battlefield_lki(
                state,
                activated_id,
                &post_cost,
                &filter,
                &ctx,
            )
        }
        None => target_filter_matches_object(state, activated_id, &filter, source_context),
    }
}

/// CR 602.1a + CR 603.2: an activation trigger's `valid_card` as matched against
/// one `AbilityActivated` event — `lower` applies the matcher's own event
/// bindings, then every `HasXInActivationCost` is bound to this activation's
/// own cost (`bind_activation_cost_x`). `None` when the trigger names no
/// source: every activated source matches. A filter the binder could not bind
/// completely matches no source (`TargetFilter::None`): an occurrence left
/// unbound never answers this activation.
fn activation_valid_card(
    trigger: &TriggerDefinition,
    activation_cost: &BoundActivationCost,
    lower: impl FnOnce(&TargetFilter) -> TargetFilter,
) -> Option<TargetFilter> {
    let mut filter = lower(trigger.valid_card.as_ref()?);
    if !super::filter::bind_activation_cost_x(&mut filter, activation_cost) {
        return Some(TargetFilter::None);
    }
    Some(filter)
}

/// CR 108.3 + CR 601.2a + CR 602.2a: Bind event-relative ownership and control
/// to the concrete player who cast the spell or activated the ability.
fn bind_triggering_player_controller(filter: &TargetFilter, player: PlayerId) -> TargetFilter {
    let mut bound = filter.clone();
    let mut complete = true;
    rewrite_filter_props::<()>(
        &mut bound,
        &mut |node, _, _| {
            if let TargetFilter::Typed(TypedFilter {
                controller: Some(controller @ ControllerRef::TriggeringPlayer),
                ..
            }) = node
            {
                *controller = ControllerRef::SpecificPlayer { id: player };
            }
        },
        &mut |prop| {
            if let FilterProp::Owned {
                controller: controller @ ControllerRef::TriggeringPlayer,
            } = prop
            {
                *controller = ControllerRef::SpecificPlayer { id: player };
            }
        },
        &mut |_| {},
        &mut complete,
        false,
        None,
    );
    if complete {
        bound
    } else {
        TargetFilter::None
    }
}

/// CR 606.2: a loyalty ability has a loyalty symbol in its cost.
/// CR 603.2: pending activation events trigger when their actor and source match.
/// CR 109.5: actor scopes are relative to the trigger source's controller;
/// legacy absent actor scope retains the implicit "you" convention.
/// Optional `valid_card` independently filters the activated source (for example,
/// a Chandra planeswalker or the enchanted planeswalker).
pub(super) fn match_loyalty_ability_activated(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::AbilityActivated {
        player_id,
        source_id: activated_id,
        kind: crate::types::events::ActivatedAbilityKind::Loyalty,
        trigger_state,
        activation_cost,
        ..
    } = event
    else {
        return false;
    };
    if !trigger_state.is_pending() {
        return false;
    }
    let actor_matches = match trigger.valid_target.as_ref() {
        Some(_) => valid_player_matches(trigger, state, *player_id, source_context),
        None => source_context.source_read(state).controller() == *player_id,
    };
    if !actor_matches {
        return false;
    }
    // CR 602.1a: an activation-cost property reads this activation's own cost
    // from the event, as in `activated_source_matches`.
    activation_valid_card(trigger, activation_cost, TargetFilter::clone).is_none_or(|filter| {
        target_filter_matches_object(state, *activated_id, &filter, source_context)
    })
}

/// CR 702.26c: Matches when a permanent phases in.
pub(super) fn match_phase_in(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    if let GameEvent::PermanentPhasedIn { object_id } = event {
        if trigger.valid_card.is_some() {
            valid_card_matches(trigger, state, *object_id, source_context)
        } else {
            *object_id == source_id
        }
    } else {
        false
    }
}
/// CR 702.26b: Matches when a permanent phases out.
/// Uses phased-out-aware filter because the object's phase_status is already
/// set to PhasedOut when this event fires (see `phase_out_object`).
pub(super) fn match_phase_out(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    if let GameEvent::PermanentPhasedOut { object_id, .. } = event {
        if let Some(filter) = &trigger.valid_card {
            let ctx = super::filter::FilterContext::from_trigger_source(source_context);
            super::filter::matches_target_filter_including_phased_out(
                state, *object_id, filter, &ctx,
            )
        } else {
            *object_id == source_id
        }
    } else {
        false
    }
}
pub(super) fn match_unimplemented(
    _event: &GameEvent,
    _trigger: &TriggerDefinition,
    _source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    false
}

// ---------------------------------------------------------------------------
// CR 702.122e: Crew trigger matchers
// ---------------------------------------------------------------------------

/// CR 702.122e: Matches when a Vehicle's crew ability resolves.
/// Both `Crewed` and `BecomesCrewed` are semantically identical — different Oracle text
/// phrasings for the same trigger condition.
pub(super) fn match_vehicle_crewed(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    matches!(event, GameEvent::VehicleCrewed { vehicle_id, .. } if *vehicle_id == Some(source_id))
}

/// CR 702.184a: Matches when a Spacecraft's station ability resolves.
/// Fires for "Whenever ~ is stationed" on the specific Spacecraft only —
/// other Spacecraft being stationed never triggers this.
pub(super) fn match_stationed(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    matches!(event, GameEvent::Stationed { spacecraft_id, .. } if *spacecraft_id == source_id)
}

/// CR 702.171a + CR 702.171b: Matches when a Mount's saddle ability resolves.
/// Both `Saddled` and `BecomesSaddled` are semantically identical — different
/// Oracle phrasings for the same trigger condition, consistent with how
/// `Crewed` / `BecomesCrewed` share `match_vehicle_crewed`.
pub(super) fn match_saddled(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    _state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    matches!(event, GameEvent::Saddled { mount_id, .. } if *mount_id == Some(source_id))
}

/// CR 702.122: Actor-side crew trigger — fires when any creature in the crew
/// ability's tapped-cost list matches the trigger's `valid_card` filter.
/// For self-only triggers (Gearshift Ace: "Whenever ~ crews a Vehicle"), the
/// filter is `SelfRef` and reduces to a source_id membership check. For
/// compound-subject triggers (Tiana: "Tiana or another legendary creature
/// you control crews a Vehicle"), the filter's Or-branches are evaluated
/// against each creature via `matches_target_filter`.
pub(super) fn match_crews(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::VehicleCrewed { creatures, .. } = event else {
        return false;
    };
    match_actor_against_filter(creatures, trigger, source_context, state)
}

/// CR 702.171c: Actor-side saddle trigger — analogous to `match_crews`.
pub(super) fn match_saddles(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let GameEvent::Saddled { creatures, .. } = event else {
        return false;
    };
    match_actor_against_filter(creatures, trigger, source_context, state)
}

/// CR 702.122 + CR 702.171c: Compound actor-side trigger — fires on either
/// saddling a Mount OR crewing a Vehicle.
pub(super) fn match_saddles_or_crews(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    match_saddles(event, trigger, source_context, state)
        || match_crews(event, trigger, source_context, state)
}

/// Shared helper: checks whether any object_id in `actors` matches the trigger's
/// `valid_card` filter. Falls back to `source_id` membership if `valid_card` is
/// `None` (pre-filter trigger definitions, e.g., Forge-format ingest).
fn match_actor_against_filter(
    actors: &[ObjectId],
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let source_id = source_event_subject_id(source_context);
    match &trigger.valid_card {
        None => actors.contains(&source_id),
        Some(filter) => {
            let ctx = super::filter::FilterContext::from_trigger_source(source_context);
            actors
                .iter()
                .any(|&cid| super::filter::matches_target_filter(state, cid, filter, &ctx))
        }
    }
}

// ---------------------------------------------------------------------------
// Avatar crossover: Bending trigger matchers
// ---------------------------------------------------------------------------

/// Matches GameEvent::Firebend for the controller of this trigger's source.
pub(super) fn match_firebend(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::Firebend { controller, .. } = event {
        *controller == source_context.source_read(state).controller()
    } else {
        false
    }
}

/// Matches GameEvent::Airbend for the controller of this trigger's source.
pub(super) fn match_airbend(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::Airbend { controller, .. } = event {
        *controller == source_context.source_read(state).controller()
    } else {
        false
    }
}

/// Matches GameEvent::Earthbend for the controller of this trigger's source.
pub(super) fn match_earthbend(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::Earthbend { controller, .. } = event {
        *controller == source_context.source_read(state).controller()
    } else {
        false
    }
}

/// Matches GameEvent::Waterbend for the controller of this trigger's source.
pub(super) fn match_waterbend(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::Waterbend { controller, .. } = event {
        *controller == source_context.source_read(state).controller()
    } else {
        false
    }
}

/// Matches any of the four bending GameEvents (for Avatar Aang's "whenever you
/// firebend, airbend, earthbend, or waterbend" trigger).
pub(super) fn match_elemental_bend(
    event: &GameEvent,
    _trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    let controller = match event {
        GameEvent::Firebend { controller, .. }
        | GameEvent::Airbend { controller, .. }
        | GameEvent::Earthbend { controller, .. }
        | GameEvent::Waterbend { controller, .. } => controller,
        _ => return false,
    };
    *controller == source_context.source_read(state).controller()
}

/// CR 700.14: Expend N — fires when cumulative mana spent on spells this turn
/// crosses the threshold for the first time.
/// prev < threshold <= new_cumulative means we just crossed it.
/// The crossing math guarantees at-most-once-per-turn without needing OncePerTurn.
pub(super) fn match_mana_expend(
    event: &GameEvent,
    trigger: &TriggerDefinition,
    source_context: &TriggerSourceContext,
    state: &GameState,
) -> bool {
    if let GameEvent::ManaExpended {
        player_id,
        amount_spent,
        new_cumulative,
    } = event
    {
        let threshold = trigger.expend_threshold.unwrap_or(0);
        let prev = new_cumulative.saturating_sub(*amount_spent);
        // CR 700.14: Fires when crossing the threshold
        if prev >= threshold || *new_cumulative < threshold {
            return false;
        }
        // Check that this player is the trigger's controller
        valid_player_is_controller(state, *player_id, source_context)
    } else {
        false
    }
}

/// Check that a player is the controller of the trigger source.
fn valid_player_is_controller(
    state: &GameState,
    player_id: PlayerId,
    source_context: &TriggerSourceContext,
) -> bool {
    source_context.source_read(state).controller() == player_id
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) fn test_trigger_source_context(
    state: &GameState,
    source_id: ObjectId,
) -> TriggerSourceContext {
    state.objects.get(&source_id).map_or_else(
        || {
            // Event-global matcher tests may not need a source object. This test-only
            // projection still pins their synthetic source to one incarnation.
            crate::game::game_object::GameObject::new(
                source_id,
                crate::types::identifiers::CardId(0),
                PlayerId(0),
                "test source".to_string(),
                Zone::Battlefield,
            )
            .snapshot_for_zone_change(source_id, Some(Zone::Battlefield), Zone::Battlefield)
            .trigger_source_context()
            .expect("zone-change snapshot always captures a source context")
            .clone()
        },
        |source| crate::game::triggers::trigger_source_context_for_latch(state, source),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::game_object::ObjectIncarnationRefExt;
    use crate::game::game_object::{AttachTarget, RoomDoor};
    use crate::game::zones::create_object;
    use crate::parser::oracle_trigger::parse_trigger_line;
    use crate::types::ability::{
        CoinFlipResult, Comparator, ControllerRef, DamageAmountScope, DamageAmountThreshold,
        DieResultFilter, FilterProp, QuantityExpr, ResolvedAbility, TargetFilter, TriggerCondition,
        TriggerDefinition, TypeFilter, TypedFilter,
    };
    use crate::types::card_type::CoreType;
    use crate::types::events::{ClashResult, GameEvent, ManaTapState, PlayerActionKind};
    use crate::types::game_state::{
        CastingVariant, GameState, StackEntry, StackEntryKind, ZoneChangeRecord,
    };
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::keywords::Keyword;
    use crate::types::player::{PlayerCounterKind, PlayerId};
    use crate::types::zones::Zone;

    #[test]
    fn bind_triggering_player_controller_rewrites_negated_ownership() {
        let player = PlayerId(2);
        let not_owned_by = |controller| {
            TargetFilter::Typed(TypedFilter::default().properties(vec![FilterProp::Not {
                prop: Box::new(FilterProp::Owned { controller }),
            }]))
        };

        assert_eq!(
            bind_triggering_player_controller(
                &not_owned_by(ControllerRef::TriggeringPlayer),
                player
            ),
            not_owned_by(ControllerRef::SpecificPlayer { id: player }),
        );
    }

    fn setup() -> GameState {
        GameState::new_two_player(42)
    }

    /// CR 102.1 + CR 603.2 + CR 119.1 — the load-bearing `PlayerMatching` arm in
    /// `player_matches_filter`.
    ///
    /// The match ends in `_ => true`, which is FAIL-OPEN: without this arm the
    /// predicate would admit every player with no compile error, reproducing
    /// exactly the bug this change fixes (Namor firing on every player attack).
    ///
    /// Revert-failing: delete the arm and the two negative assertions flip.
    #[test]
    fn player_matching_life_predicate_admits_only_qualifying_players() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Namor, Atlantean King".to_string(),
            Zone::Battlefield,
        );
        // Controller P0 at 20; P1 above it, P2 below it, and the boundary case.
        state.players[0].life = 20;
        state.players[1].life = 30;
        state.players[2].life = 5;

        let filter = TargetFilter::PlayerMatching {
            player: Box::new(crate::types::ability::PlayerFilter::PlayerAttribute {
                relation: crate::types::ability::PlayerRelation::All,
                attr: Box::new(crate::types::ability::QuantityRef::LifeTotal {
                    player: crate::types::ability::PlayerScope::ScopedPlayer,
                }),
                comparator: Comparator::GT,
                value: Box::new(QuantityExpr::Ref {
                    qty: crate::types::ability::QuantityRef::LifeTotal {
                        player: crate::types::ability::PlayerScope::Controller,
                    },
                }),
            }),
        };
        let ctx = test_trigger_source_context(&state, source_id);

        assert!(
            player_matches_filter(&filter, &state, PlayerId(1), &ctx),
            "30 > 20 must match"
        );
        assert!(
            !player_matches_filter(&filter, &state, PlayerId(2), &ctx),
            "5 <= 20 must NOT match — the `_ => true` tail is fail-open, so this \
             is the assertion that catches a missing PlayerMatching arm"
        );
        // GT, not GE: the controller's own equal life total does not qualify.
        assert!(
            !player_matches_filter(&filter, &state, PlayerId(0), &ctx),
            "20 is not MORE than 20"
        );
    }

    /// CR 109.4 — the `ControlsCount` payload evaluates through the same single
    /// authority, so the carrier is genuinely predicate-generic rather than
    /// life-specific.
    #[test]
    fn player_matching_controls_count_predicate_discriminates_players() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Owlbear Cub".to_string(),
            Zone::Battlefield,
        );
        // P1 controls two lands; P2 controls none.
        for i in 0..2 {
            let land = create_object(
                &mut state,
                CardId(100 + i),
                PlayerId(1),
                "Forest".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&land)
                .expect("land must exist")
                .card_types
                .core_types
                .push(CoreType::Land);
        }

        let filter = TargetFilter::PlayerMatching {
            player: Box::new(crate::types::ability::PlayerFilter::ControlsCount {
                relation: crate::types::ability::PlayerRelation::All,
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Land],
                    ..Default::default()
                }),
                comparator: Comparator::GE,
                count: Box::new(QuantityExpr::Fixed { value: 2 }),
            }),
        };
        let ctx = test_trigger_source_context(&state, source_id);

        assert!(
            player_matches_filter(&filter, &state, PlayerId(1), &ctx),
            "P1 controls two lands and must match"
        );
        assert!(
            !player_matches_filter(&filter, &state, PlayerId(2), &ctx),
            "P2 controls no lands and must not match"
        );
    }

    /// CR 120.3 + CR 102.2 — `is_player_scope_damage_filter` classifies a player
    /// predicate as a PLAYER recipient. Decided, not defaulted: the match ends
    /// in `_ => false`, so nothing but this pin records the decision.
    ///
    /// Cartographer's Hawk produces a `PlayerMatching` damage recipient for its
    /// event-time player-relative trigger; this pin keeps future changes
    /// deliberate.
    #[test]
    fn player_matching_is_a_player_scope_damage_recipient() {
        let filter = TargetFilter::PlayerMatching {
            player: Box::new(crate::types::ability::PlayerFilter::Opponent),
        };
        assert!(is_player_scope_damage_filter(&filter));
        // Contrast: a real object filter stays object-scoped.
        assert!(!is_player_scope_damage_filter(&TargetFilter::Typed(
            TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                ..Default::default()
            }
        )));
    }

    #[test]
    fn trigger_matcher_covers_registry_entries() {
        let registry = build_trigger_registry();
        for mode in registry.keys() {
            assert!(
                trigger_matcher(mode.clone()).is_some(),
                "missing direct matcher for {mode:?}"
            );
        }
    }

    /// CR 615.13: `DamagePreventedOnce` must resolve to the SAME real matcher
    /// from BOTH authorities — the `LazyLock` HashMap (`build_trigger_registry`)
    /// and the direct `trigger_matcher` match arm.
    ///
    /// This is mode-specific rather than a general sweep on purpose: the two
    /// authorities already diverge on ~19 pre-existing modes (the registry inserts
    /// `match_unimplemented` for them while the match arm folds them into
    /// `match_visit_attraction`), so a general `fn_addr_eq` sweep would fail on
    /// drift this change did not create. Generalizing it is deferred follow-up
    /// work that must first adjudicate those 19.
    ///
    /// Why the generic `trigger_matcher_covers_registry_entries` does NOT cover
    /// this: that test iterates `registry.keys()`, so a mode DROPPED from the
    /// registry is never visited and its assertion never runs. The registry entry
    /// for this mode used to come from the `unimplemented_modes` INSERT LOOP, so
    /// removing the array entry without adding a compensating `r.insert` would
    /// silently delete the key. That would flip `coverage.rs`'s `mode_supported`
    /// (which gates on registry membership) from true to false and make
    /// `unimplemented_mechanics` report Selfless Squire's WORKING trigger as an
    /// unimplemented mechanic, while runtime dispatch (which uses the match arm)
    /// kept working — a silent coverage regression invisible to every runtime test.
    #[test]
    fn damage_prevented_once_registry_and_match_arm_agree() {
        let registry = build_trigger_registry();

        // Leg 1 — presence. Catches a bare array removal with no compensating insert.
        let from_registry = *registry
            .get(&TriggerMode::DamagePreventedOnce)
            .expect("DamagePreventedOnce must be in the trigger registry");

        // Leg 2 — agreement. Catches a one-sided re-stub of either authority.
        let from_arm = trigger_matcher(TriggerMode::DamagePreventedOnce)
            .expect("DamagePreventedOnce must have a direct matcher");
        assert!(
            std::ptr::fn_addr_eq(from_registry, from_arm),
            "registry and match arm resolve DamagePreventedOnce to different matchers"
        );

        // Leg 3 — reach guard. Catches BOTH sides being re-stubbed in step, which
        // legs 1 and 2 would both pass. The matcher obtained FROM THE REGISTRY must
        // answer true on a positive prevention event.
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Selfless Squire".to_string(),
            Zone::Battlefield,
        );
        let trigger = TriggerDefinition::new(TriggerMode::DamagePreventedOnce)
            .valid_target(TargetFilter::Controller);
        let event = GameEvent::DamagePrevented {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Player(PlayerId(0)),
            amount: 4,
            hits: Default::default(),
            is_combat: Default::default(),
        };
        assert!(
            from_registry(
                &event,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state,
            ),
            "registry-obtained matcher must fire on a positive prevention event"
        );
    }

    /// CR 120.3: recipient scoping for prevention triggers — a player-scoped
    /// trigger ("damage that would be dealt to you") fires only for its
    /// controller, never for another player and never for an object.
    ///
    /// Multi-authority hostile fixture: a 3-player game gives three candidate
    /// recipients, only one of which is correct. Revert-failing: dropping the
    /// recipient half (leaving `valid_target` unset in the parser, or removing the
    /// `valid_player_matches` call in the matcher) makes the wrong-player case fire.
    #[test]
    fn damage_prevented_recipient_scoping_rejects_other_players_and_objects() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Selfless Squire".to_string(),
            Zone::Battlefield,
        );
        let bystander = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        let trigger = TriggerDefinition::new(TriggerMode::DamagePreventedOnce)
            .valid_target(TargetFilter::Controller);
        let ctx = test_trigger_source_context(&state, source);

        // Paired positive reach-guard: prevention for the controller fires.
        assert!(
            match_damage_prevented(
                &GameEvent::DamagePrevented {
                    damage_batch_id: Default::default(),
                    source_id: source,
                    target: TargetRef::Player(PlayerId(0)),
                    amount: 3,
                    hits: Default::default(),
                    is_combat: Default::default(),
                },
                &trigger,
                &ctx,
                &state,
            ),
            "prevention for the trigger's controller must fire"
        );

        // Negative 1: a different player's prevention must not fire.
        for other in [PlayerId(1), PlayerId(2)] {
            assert!(
                !match_damage_prevented(
                    &GameEvent::DamagePrevented {
                        damage_batch_id: Default::default(),
                        source_id: source,
                        target: TargetRef::Player(other),
                        amount: 3,
                        hits: Default::default(),
                        is_combat: Default::default(),
                    },
                    &trigger,
                    &ctx,
                    &state,
                ),
                "player-scoped prevention trigger must not fire for {other:?}"
            );
        }

        // Negative 2: CR 120.3 — a player-scoped trigger must not fire when an
        // OBJECT is the recipient, not even its own source object.
        for object in [source, bystander] {
            assert!(
                !match_damage_prevented(
                    &GameEvent::DamagePrevented {
                        damage_batch_id: Default::default(),
                        source_id: source,
                        target: TargetRef::Object(object),
                        amount: 3,
                        hits: Default::default(),
                        is_combat: Default::default(),
                    },
                    &trigger,
                    &ctx,
                    &state,
                ),
                "player-scoped prevention trigger must not fire on object damage"
            );
        }

        // Cross-direction: an object-scoped trigger ("dealt to ~") is the mirror —
        // it fires on its own object and not on the controller.
        let self_trigger = TriggerDefinition::new(TriggerMode::DamagePreventedOnce)
            .valid_card(TargetFilter::SelfRef);
        assert!(
            match_damage_prevented(
                &GameEvent::DamagePrevented {
                    damage_batch_id: Default::default(),
                    source_id: source,
                    target: TargetRef::Object(source),
                    amount: 3,
                    hits: Default::default(),
                    is_combat: Default::default(),
                },
                &self_trigger,
                &ctx,
                &state,
            ),
            "object-scoped prevention trigger must fire on its own object"
        );
        assert!(
            !match_damage_prevented(
                &GameEvent::DamagePrevented {
                    damage_batch_id: Default::default(),
                    source_id: source,
                    target: TargetRef::Player(PlayerId(0)),
                    amount: 3,
                    hits: Default::default(),
                    is_combat: Default::default(),
                },
                &self_trigger,
                &ctx,
                &state,
            ),
            "object-scoped prevention trigger must not fire on player damage"
        );
        assert!(
            !match_damage_prevented(
                &GameEvent::DamagePrevented {
                    damage_batch_id: Default::default(),
                    source_id: source,
                    target: TargetRef::Object(bystander),
                    amount: 3,
                    hits: Default::default(),
                    is_combat: Default::default(),
                },
                &self_trigger,
                &ctx,
                &state,
            ),
            "self-scoped prevention trigger must not fire on another object"
        );
    }

    /// CR 615.13 (Matt M5): qualifier-bearing `DamagePreventedOnce` defs never
    /// fire — the event may name the shield host (or sentinel) instead of the damage
    /// source, and carries no rules-readable combat flag, so neither a kind qualifier nor a
    /// source filter can be honored. The source filter below deliberately
    /// MATCHES the aggregate id: pre-fix this fires on shield-host identity.
    #[test]
    fn damage_prevented_qualified_forms_do_not_fire() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Selfless Squire".to_string(),
            Zone::Battlefield,
        );
        let event = GameEvent::DamagePrevented {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Player(PlayerId(0)),
            amount: 3,
            // Filled in, and still nothing a qualifier may read.
            hits: crate::types::events::PreventedHit::alone(source, 3, 0, true),
            is_combat: crate::types::display_only::DisplayOnly::new(Some(true)),
        };
        let ctx = test_trigger_source_context(&state, source);

        // Paired positive reach-guard: the unqualified Squire shape fires.
        let plain = TriggerDefinition::new(TriggerMode::DamagePreventedOnce)
            .valid_target(TargetFilter::Controller);
        assert!(
            match_damage_prevented(&event, &plain, &ctx, &state),
            "unqualified prevention trigger must fire"
        );

        // Combat/noncombat kind qualifiers cannot be honored: the event's flag is
        // display only. Both stay silent on the same prevention.
        for kind in [
            DamageKindFilter::CombatOnly,
            DamageKindFilter::NoncombatOnly,
        ] {
            let qualified = TriggerDefinition::new(TriggerMode::DamagePreventedOnce)
                .valid_target(TargetFilter::Controller)
                .damage_kind(kind);
            assert!(
                !match_damage_prevented(&event, &qualified, &ctx, &state),
                "kind-qualified prevention trigger must not fire: {kind:?}"
            );
        }

        // Source-qualified form: the filter matches the aggregate shield-host
        // id, so pre-fix this fires — on host identity, not the damage source.
        let source_qualified = TriggerDefinition::new(TriggerMode::DamagePreventedOnce)
            .valid_target(TargetFilter::Controller)
            .valid_source(TargetFilter::SpecificObject { id: source });
        assert!(
            !match_damage_prevented(&event, &source_qualified, &ctx, &state),
            "source-qualified prevention trigger must not fire on aggregate identity"
        );
    }

    /// CR 615.13: "... and prevents some or all of that damage" — an application
    /// that prevents nothing is not a trigger event.
    ///
    /// Revert-failing: deleting the `amount == 0` guard flips the negative.
    #[test]
    fn damage_prevented_zero_amount_does_not_trigger() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Selfless Squire".to_string(),
            Zone::Battlefield,
        );
        let trigger = TriggerDefinition::new(TriggerMode::DamagePreventedOnce)
            .valid_target(TargetFilter::Controller);
        let ctx = test_trigger_source_context(&state, source);

        assert!(
            !match_damage_prevented(
                &GameEvent::DamagePrevented {
                    damage_batch_id: Default::default(),
                    source_id: source,
                    target: TargetRef::Player(PlayerId(0)),
                    amount: 0,
                    hits: Default::default(),
                    is_combat: Default::default(),
                },
                &trigger,
                &ctx,
                &state,
            ),
            "a zero-prevention application must not trigger"
        );

        // Paired positive reach-guard: the same fixture with a nonzero amount
        // fires, proving the negative is not vacuous.
        assert!(
            match_damage_prevented(
                &GameEvent::DamagePrevented {
                    damage_batch_id: Default::default(),
                    source_id: source,
                    target: TargetRef::Player(PlayerId(0)),
                    amount: 1,
                    hits: Default::default(),
                    is_combat: Default::default(),
                },
                &trigger,
                &ctx,
                &state,
            ),
            "the same fixture with amount=1 must fire"
        );
    }

    /// The matcher rejects non-prevention events outright — it must not be a
    /// catch-all that fires on ordinary damage (charter row 2's negative).
    #[test]
    fn damage_prevented_matcher_ignores_unprevented_damage() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Selfless Squire".to_string(),
            Zone::Battlefield,
        );
        let trigger = TriggerDefinition::new(TriggerMode::DamagePreventedOnce)
            .valid_target(TargetFilter::Controller);
        let ctx = test_trigger_source_context(&state, source);

        assert!(!match_damage_prevented(
            &GameEvent::DamageDealt {
                damage_batch_id: Default::default(),
                source_id: source,
                target: TargetRef::Player(PlayerId(0)),
                amount: 4,
                is_combat: false,
                excess: 0,
                source_incarnation: None,
                target_incarnation: None,
            },
            &trigger,
            &ctx,
            &state,
        ));
    }

    #[test]
    fn trigger_registry_includes_crank_contraption() {
        let registry = build_trigger_registry();
        assert!(registry.contains_key(&TriggerMode::CrankContraption));
    }

    #[test]
    fn trigger_registry_includes_loyalty_ability_activated() {
        // CR 606.2: HashMap insert is not compile-enforced; guard the registry
        // entry so "Whenever you activate a loyalty ability" cannot silently
        // stop firing if the insert is dropped during a refactor.
        let registry = build_trigger_registry();
        assert!(registry.contains_key(&TriggerMode::LoyaltyAbilityActivated));
    }

    /// CR 603.2 + CR 603.10 / CR 603.10d: both control-change sides are registry
    /// keys. `HashMap` insert is not compile-enforced, so a dropped `Gains` insert
    /// would silently stop "When you gain control of ~" (Risky Move) from firing.
    #[test]
    fn trigger_registry_includes_both_changes_controller_sides() {
        let registry = build_trigger_registry();
        for side in [ControlChangeSide::Loses, ControlChangeSide::Gains] {
            assert!(
                registry.contains_key(&TriggerMode::ChangesController { side }),
                "registry must key ChangesController {{ side: {side:?} }}"
            );
        }
    }

    /// CR 603.2 + CR 603.3b: the three printed observer shapes are registry
    /// keys (`HashMap` insert is not compile-enforced).
    #[test]
    fn trigger_registry_includes_printed_ability_triggered_shapes() {
        use crate::types::statics::TriggerCause;
        use crate::types::triggers::CausedAbilitySource;
        let registry = build_trigger_registry();
        for (cause, source) in [
            (
                TriggerCause::CreatureAttacking,
                CausedAbilitySource::CausingObject,
            ),
            (
                TriggerCause::EntersBattlefield {
                    entrant_filter: crate::types::ability::TargetFilter::Typed(
                        crate::types::ability::TypedFilter::permanent(),
                    ),
                    entrant: crate::types::statics::CausingObject::Any,
                },
                CausedAbilitySource::CausingObject,
            ),
            (
                TriggerCause::EntersBattlefield {
                    entrant_filter: crate::types::ability::TargetFilter::Typed(
                        crate::types::ability::TypedFilter::permanent(),
                    ),
                    entrant: crate::types::statics::CausingObject::Any,
                },
                CausedAbilitySource::Any,
            ),
        ] {
            let mode = TriggerMode::AbilityTriggered { cause, source };
            assert!(registry.contains_key(&mode), "registry must key {mode:?}");
        }
    }

    /// A `ControllerChanged` carrying evidence captured from the current board,
    /// as a control-change instruction records it immediately before its change.
    fn controller_changed(state: &mut GameState, object: ObjectId, old: u8, new: u8) -> GameEvent {
        GameEvent::ControllerChanged {
            object_id: object,
            old_controller: PlayerId(old),
            new_controller: PlayerId(new),
            evidence: state.control_change_evidence_for_test(object),
        }
    }

    /// CR 603.2 + CR 603.7d: a non-self source (Stolen Uniform's delayed trigger
    /// shape — a `SpecificObject` subject, source controller constant) matches a
    /// `Gains` trigger iff the source's controller is the gaining player, a
    /// `Loses` trigger iff it is the losing player, and an unchanged controller
    /// never matches.
    ///
    /// Revert-failing: flipping the `participant` call in `match_changes_controller`
    /// swaps the two sides' assertions.
    #[test]
    fn changes_controller_non_self_source_matches_its_controllers_side() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Delayed Source".to_string(),
            Zone::Graveyard,
        );
        let subject = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Subject".to_string(),
            Zone::Battlefield,
        );
        let context = test_trigger_source_context(&state, source_id);
        let trigger_for = |side| {
            let mut trigger = make_trigger(TriggerMode::ChangesController { side });
            trigger.valid_card = Some(TargetFilter::SpecificObject { id: subject });
            trigger
        };
        let gains = trigger_for(ControlChangeSide::Gains);
        let loses = trigger_for(ControlChangeSide::Loses);

        // Source controller P1 gains the subject from P0.
        let gained = controller_changed(&mut state, subject, 0, 1);
        assert!(match_changes_controller(&gained, &gains, &context, &state));
        assert!(!match_changes_controller(&gained, &loses, &context, &state));

        // Source controller P1 loses the subject to P0.
        let lost = controller_changed(&mut state, subject, 1, 0);
        assert!(match_changes_controller(&lost, &loses, &context, &state));
        assert!(!match_changes_controller(&lost, &gains, &context, &state));

        // An unchanged controller is not a control change on either side.
        let unchanged = controller_changed(&mut state, subject, 1, 1);
        assert!(!match_changes_controller(
            &unchanged, &gains, &context, &state
        ));
        assert!(!match_changes_controller(
            &unchanged, &loses, &context, &state
        ));
    }

    /// CR 102.3: "from another player" includes a teammate. A self-ref `Gains`
    /// source matches a teammate-to-teammate control change in Two-Headed Giant.
    ///
    /// Documentation pin, not a revert-failing claim: it locks the "another
    /// player includes a teammate" reading against a future opponent-only filter.
    #[test]
    fn changes_controller_gains_includes_a_teammate_in_two_headed_giant() {
        let mut state = GameState::new(
            crate::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Risky Move".to_string(),
            Zone::Battlefield,
        );
        let context = test_trigger_source_context(&state, source_id);
        let mut trigger = make_trigger(TriggerMode::ChangesController {
            side: ControlChangeSide::Gains,
        });
        trigger.valid_card = Some(TargetFilter::SelfRef);
        // P0 and P1 are teammates in Two-Headed Giant (seats 0/1 vs 2/3).
        assert_eq!(
            crate::game::players::teammates(&state, PlayerId(0)),
            vec![PlayerId(1)],
            "reach guard: P0 and P1 must be teammates"
        );
        let changed = controller_changed(&mut state, source_id, 0, 1);
        assert!(match_changes_controller(
            &changed, &trigger, &context, &state
        ));
    }

    /// Helper to create a minimal TriggerDefinition with typed fields.
    fn make_trigger(mode: TriggerMode) -> TriggerDefinition {
        TriggerDefinition::new(mode)
    }

    /// Issue #5249 — The Spear of Bashenga: "Whenever equipped creature attacks
    /// the monarch, ...". `AttackTargetFilter::Monarch` is a Player-type attack
    /// whose defending player must currently hold the monarch designation
    /// (CR 726.1). The identity check is stateful (`state.monarch`), so it lives
    /// in `attack_target_matches`, not the pure type matcher. Attacking the
    /// monarch matches; attacking a non-monarch player does not; and with no
    /// monarch in the game (CR 726.1) it never matches — the revert canary.
    #[test]
    fn attack_target_matches_monarch_requires_monarch_defender() {
        let mut state = setup();
        let mut trigger = make_trigger(TriggerMode::Attacks);
        trigger.attack_target_filter = Some(crate::types::triggers::AttackTargetFilter::Monarch);
        let source_id = ObjectId(99);

        // P1 is the monarch; attacking P1 matches.
        state.monarch = Some(PlayerId(1));
        assert!(
            attack_target_matches(
                &trigger,
                &state,
                crate::game::combat::AttackTarget::Player(PlayerId(1)),
                PlayerId(1),
                &test_trigger_source_context(&state, source_id),
            ),
            "attacking the monarch (P1) must match"
        );

        // P0 is NOT the monarch; attacking P0 must NOT match (the reported bug).
        assert!(
            !attack_target_matches(
                &trigger,
                &state,
                crate::game::combat::AttackTarget::Player(PlayerId(0)),
                PlayerId(0),
                &test_trigger_source_context(&state, source_id),
            ),
            "attacking a non-monarch player must NOT match"
        );

        // No monarch in the game (CR 726.1) → never matches, even for the
        // fallback defending player.
        state.monarch = None;
        assert!(
            !attack_target_matches(
                &trigger,
                &state,
                crate::game::combat::AttackTarget::Player(PlayerId(1)),
                PlayerId(1),
                &test_trigger_source_context(&state, source_id),
            ),
            "with no monarch, the monarch attack-target filter must never match"
        );
    }

    /// CR 701.31 / CR 701.31d / CR 901.11: the unified `match_planeswalked` matcher
    /// reads the `PlaneswalkRole` off the trigger's mode. `Any` fires for every
    /// `Planeswalked` event regardless of endpoint (The Doctor's Childhood Barn's
    /// delayed phase-in); `From`/`To` bind the source to that endpoint. Non-
    /// planeswalk events never fire.
    #[test]
    fn match_planeswalked_binds_source_per_role() {
        let state = setup();
        let source_id = ObjectId(99);
        let any = make_trigger(TriggerMode::Planeswalked {
            role: PlaneswalkRole::Any,
        });
        let from = make_trigger(TriggerMode::Planeswalked {
            role: PlaneswalkRole::From,
        });
        let to = make_trigger(TriggerMode::Planeswalked {
            role: PlaneswalkRole::To,
        });

        // `Any` fires for a plain planeswalk with unrelated endpoints; the source
        // need not be either endpoint.
        let ev = GameEvent::Planeswalked {
            player_id: PlayerId(0),
            from: Some(ObjectId(10)),
            to: Some(ObjectId(11)),
        };
        assert!(match_planeswalked(
            &ev,
            &any,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
        // `From`/`To` require the source to be the respective endpoint.
        assert!(!match_planeswalked(
            &ev,
            &from,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
        assert!(!match_planeswalked(
            &ev,
            &to,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        // Source is the `from` endpoint: only `From` (and `Any`) fire.
        let ev_from = GameEvent::Planeswalked {
            player_id: PlayerId(0),
            from: Some(source_id),
            to: Some(ObjectId(11)),
        };
        assert!(match_planeswalked(
            &ev_from,
            &from,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
        assert!(match_planeswalked(
            &ev_from,
            &any,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
        assert!(!match_planeswalked(
            &ev_from,
            &to,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        // Source is the `to` endpoint: only `To` (and `Any`) fire.
        let ev_to = GameEvent::Planeswalked {
            player_id: PlayerId(0),
            from: Some(ObjectId(10)),
            to: Some(source_id),
        };
        assert!(match_planeswalked(
            &ev_to,
            &to,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
        assert!(match_planeswalked(
            &ev_to,
            &any,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
        assert!(!match_planeswalked(
            &ev_to,
            &from,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        // `Any` fires even when both endpoints are absent (empty-deck edge cases).
        let ev_empty = GameEvent::Planeswalked {
            player_id: PlayerId(1),
            from: None,
            to: None,
        };
        assert!(match_planeswalked(
            &ev_empty,
            &any,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
        assert!(!match_planeswalked(
            &ev_empty,
            &from,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
        assert!(!match_planeswalked(
            &ev_empty,
            &to,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        // Does NOT fire for a non-planeswalk event, for any role.
        let other = GameEvent::ChaosEnsued {
            plane_id: source_id,
        };
        assert!(!match_planeswalked(
            &other,
            &any,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn effect_block_fires_becomes_blocked_but_not_block_side_matchers() {
        // CR 509.3c: a bare "whenever ~ becomes blocked" trigger (valid_target =
        // None) fires from an effect-block for the matching attacker.
        // CR 509.3d: the blocker-side matchers (`matching_block_events`,
        // `match_blockers_declared`) must ignore the effect-block event entirely —
        // they concrete-match `BlockersDeclared`. These assertions fail if a
        // synthetic `BlockersDeclared` were reintroduced for effect-blocks.
        let mut state = setup();
        let attacker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Effect-Blocked Attacker".to_string(),
            Zone::Battlefield,
        );
        let event = GameEvent::AttackerBecameBlocked {
            attacker,
            attacker_incarnation: None,
        };

        // Positive (CR 509.3c): the bare becomes-blocked matcher fires, source == attacker.
        let bare = make_trigger(TriggerMode::BecomesBlocked);
        let fired = matching_becomes_blocked_events(
            &event,
            &bare,
            &test_trigger_source_context(&state, attacker),
            &state,
        );
        assert_eq!(fired.len(), 1, "bare becomes-blocked fires on effect-block");

        // CR 509.3d: the "by a creature" form (valid_target set) must NOT fire.
        let mut by_creature = make_trigger(TriggerMode::BecomesBlocked);
        by_creature.valid_target = Some(TargetFilter::Any);
        assert!(
            matching_becomes_blocked_events(
                &event,
                &by_creature,
                &test_trigger_source_context(&state, attacker),
                &state
            )
            .is_empty(),
            "becomes-blocked-BY-A-CREATURE must not fire on an effect-block (CR 509.3d)"
        );

        // CR 509.3d: blocker-side matchers ignore the effect-block event.
        let blocks = make_trigger(TriggerMode::Blocks);
        assert!(
            matching_block_events(
                &event,
                &blocks,
                &test_trigger_source_context(&state, attacker),
                &state
            )
            .is_empty(),
            "block-side matcher must ignore the effect-block event (CR 509.3d)"
        );
        assert!(
            !match_blockers_declared(
                &event,
                &blocks,
                &test_trigger_source_context(&state, attacker),
                &state
            ),
            "match_blockers_declared must ignore the effect-block event (CR 509.3d)"
        );

        // Reach-guard: match_blockers_declared DOES fire on a real BlockersDeclared,
        // proving the negative above is not vacuous.
        assert!(match_blockers_declared(
            &GameEvent::BlockersDeclared {
                assignments: vec![(attacker, attacker)],
                blocker_incarnations: Vec::new(),
            },
            &blocks,
            &test_trigger_source_context(&state, attacker),
            &state,
        ));
    }

    /// CR 702.143c: an effect-driven `BecameForetold` is NOT the foretell
    /// special action, so a "whenever you foretell a card" trigger
    /// (`match_foretell`) must not fire on it — only the `Foretold` special-action
    /// event satisfies it.
    #[test]
    fn became_foretold_does_not_satisfy_foretell_trigger() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Foretell Watcher".to_string(),
            Zone::Battlefield,
        );
        let object_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Some Card".to_string(),
            Zone::Exile,
        );
        let trigger = make_trigger(TriggerMode::Foretell);

        // Negative: the effect-driven designation must not fire the trigger.
        assert!(
            !match_foretell(
                &GameEvent::BecameForetold { object_id },
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "BecameForetold must not satisfy a foretell trigger (CR 702.143c)"
        );

        // Positive control: the genuine special action (same player) does.
        assert!(
            match_foretell(
                &GameEvent::Foretold {
                    player_id: PlayerId(0),
                    object_id,
                },
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "the foretell special action must satisfy a foretell trigger"
        );
    }

    #[test]
    fn countered_trigger_uses_countering_ability_controller() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Lullmage Mentor".to_string(),
            Zone::Battlefield,
        );
        let countered_spell = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Countered Spell".to_string(),
            Zone::Stack,
        );
        let countering_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Borrowed Counter Source".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::Countered);
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::You),
        ));

        let event = GameEvent::SpellCountered {
            object_id: countered_spell,
            countered_by: countering_source,
            countered_by_controller: PlayerId(0),
        };

        assert!(match_countered(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn countered_trigger_rejects_wrong_countering_controller() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Lullmage Mentor".to_string(),
            Zone::Battlefield,
        );
        let countered_spell = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Countered Spell".to_string(),
            Zone::Stack,
        );
        let countering_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Opponent-Controlled Counter".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::Countered);
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::You),
        ));

        let event = GameEvent::SpellCountered {
            object_id: countered_spell,
            countered_by: countering_source,
            countered_by_controller: PlayerId(1),
        };

        assert!(!match_countered(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn countered_trigger_valid_card_gates_own_spell() {
        // CR 701.6a + CR 108.4: Multani's Presence -- "Whenever a spell you've
        // cast is countered". The trigger gates the COUNTERED spell via
        // `valid_card = Controller(You)`, so it fires only when the countered
        // spell's controller matches the trigger source's controller. Prove
        // the chosen `You` filter is honored: an own countered spell fires,
        // an opponent's countered spell does not.
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Multani's Presence".to_string(),
            Zone::Battlefield,
        );
        // A spell you control (owner/controller P0 == source controller).
        let own_spell = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Your Countered Spell".to_string(),
            Zone::Stack,
        );
        // A spell an opponent controls (controller P1 != source controller).
        let opponent_spell = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Opponent's Countered Spell".to_string(),
            Zone::Stack,
        );
        let countering_source = create_object(
            &mut state,
            CardId(4),
            PlayerId(1),
            "Some Counterspell".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::Countered);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::You),
        ));

        // Your spell is countered -> trigger fires (regardless of who countered it).
        let own_event = GameEvent::SpellCountered {
            object_id: own_spell,
            countered_by: countering_source,
            countered_by_controller: PlayerId(1),
        };
        assert!(
            match_countered(
                &own_event,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "your own countered spell must satisfy the trigger"
        );

        // An opponent's spell is countered -> trigger does NOT fire.
        let opponent_event = GameEvent::SpellCountered {
            object_id: opponent_spell,
            countered_by: countering_source,
            countered_by_controller: PlayerId(0),
        };
        assert!(
            !match_countered(
                &opponent_event,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "an opponent's countered spell must not satisfy the trigger"
        );
    }

    #[test]
    fn discarded_valid_target_controller_rejects_opponent_discard() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Cryptcaller Chariot".to_string(),
            Zone::Battlefield,
        );
        let discarded = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Discarded Card".to_string(),
            Zone::Graveyard,
        );
        let trigger =
            make_trigger(TriggerMode::DiscardedAll).valid_target(TargetFilter::Controller);

        assert!(!match_discarded(
            &GameEvent::Discarded {
                player_id: PlayerId(1),
                object_id: discarded,
                source_id: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(match_discarded(
            &GameEvent::Discarded {
                player_id: PlayerId(0),
                object_id: discarded,
                source_id: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
    }

    #[test]
    fn discarded_all_valid_target_and_valid_card_are_independent() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Doctor Doom, King of Latveria".to_string(),
            Zone::Battlefield,
        );
        let p0_land = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Discarded Land".to_string(),
            Zone::Graveyard,
        );
        let p1_land = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Opponent Discarded Land".to_string(),
            Zone::Graveyard,
        );
        let p0_nonland = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Discarded Creature".to_string(),
            Zone::Graveyard,
        );
        for id in [p0_land, p1_land] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Land);
        }
        state
            .objects
            .get_mut(&p0_nonland)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut trigger =
            make_trigger(TriggerMode::DiscardedAll).valid_target(TargetFilter::Controller);
        trigger.valid_card = Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Land)));

        assert!(match_discarded(
            &GameEvent::Discarded {
                player_id: PlayerId(0),
                object_id: p0_land,
                source_id: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(!match_discarded(
            &GameEvent::Discarded {
                player_id: PlayerId(1),
                object_id: p1_land,
                source_id: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(!match_discarded(
            &GameEvent::Discarded {
                player_id: PlayerId(0),
                object_id: p0_nonland,
                source_id: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));

        let broad = make_trigger(TriggerMode::DiscardedAll).valid_target(TargetFilter::Controller);
        assert!(match_discarded(
            &GameEvent::Discarded {
                player_id: PlayerId(0),
                object_id: p0_nonland,
                source_id: None,
            },
            &broad,
            &test_trigger_source_context(&state, source),
            &state,
        ));
    }

    #[test]
    fn cycled_or_discarded_valid_target_controller_rejects_opponent_event() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let card = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Cycled Card".to_string(),
            Zone::Graveyard,
        );
        let trigger =
            make_trigger(TriggerMode::CycledOrDiscarded).valid_target(TargetFilter::Controller);

        assert!(!match_cycled(
            &GameEvent::Cycled {
                player_id: PlayerId(1),
                object_id: card,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(match_cycled(
            &GameEvent::Cycled {
                player_id: PlayerId(0),
                object_id: card,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));

        // CR 702.29d: `CycledOrDiscarded` matches the `Discarded` event (which
        // cycling also emits), NOT the `Cycled` event — so it fires exactly once
        // per cycle. Opponent-scoped `Discarded` is rejected; controller is
        // matched; and the `Cycled` event is intentionally NOT matched.
        assert!(!match_cycled_or_discarded(
            &GameEvent::Cycled {
                player_id: PlayerId(0),
                object_id: card,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(!match_cycled_or_discarded(
            &GameEvent::Discarded {
                player_id: PlayerId(1),
                object_id: card,
                source_id: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(match_cycled_or_discarded(
            &GameEvent::Discarded {
                player_id: PlayerId(0),
                object_id: card,
                source_id: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
    }

    #[test]
    fn rolled_die_matcher_filters_player_and_sides() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Pixie Guide".to_string(),
            Zone::Battlefield,
        );
        let mut trigger =
            make_trigger(TriggerMode::RolledDieOnce).valid_target(TargetFilter::Controller);
        trigger.die_sides = Some(20);

        assert!(match_rolled_die(
            &GameEvent::DieRolled {
                player_id: PlayerId(0),
                sides: 20,
                result: Some(13),
                pre_entry_source: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(!match_rolled_die(
            &GameEvent::DieRolled {
                player_id: PlayerId(0),
                sides: 6,
                result: Some(4),
                pre_entry_source: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(!match_rolled_die(
            &GameEvent::DieRolled {
                player_id: PlayerId(1),
                sides: 20,
                result: Some(13),
                pre_entry_source: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
    }

    #[test]
    fn rolled_die_matcher_filters_result_face() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Complaints Clerk".to_string(),
            Zone::Battlefield,
        );
        let roll = |result: Option<u8>| GameEvent::DieRolled {
            player_id: PlayerId(0),
            sides: 6,
            result,
            pre_entry_source: None,
        };

        // CR 706.2: Exact([1]) — fires on Some(1), not Some(2).
        let mut exact_one =
            make_trigger(TriggerMode::RolledDieOnce).valid_target(TargetFilter::Controller);
        exact_one.die_result = Some(DieResultFilter::Exact(vec![1]));
        assert!(match_rolled_die(
            &roll(Some(1)),
            &exact_one,
            &test_trigger_source_context(&state, source),
            &state
        ));
        assert!(!match_rolled_die(
            &roll(Some(2)),
            &exact_one,
            &test_trigger_source_context(&state, source),
            &state
        ));

        // CR 706.2: Exact([1, 2]) — fires on 1 and 2, not 3.
        let mut exact_disj =
            make_trigger(TriggerMode::RolledDieOnce).valid_target(TargetFilter::Controller);
        exact_disj.die_result = Some(DieResultFilter::Exact(vec![1, 2]));
        assert!(match_rolled_die(
            &roll(Some(1)),
            &exact_disj,
            &test_trigger_source_context(&state, source),
            &state
        ));
        assert!(match_rolled_die(
            &roll(Some(2)),
            &exact_disj,
            &test_trigger_source_context(&state, source),
            &state
        ));
        assert!(!match_rolled_die(
            &roll(Some(3)),
            &exact_disj,
            &test_trigger_source_context(&state, source),
            &state
        ));

        // CR 706.2: AtLeast(3) — fires on Some(3)/Some(6), not Some(2).
        let mut at_least =
            make_trigger(TriggerMode::RolledDieOnce).valid_target(TargetFilter::Controller);
        at_least.die_result = Some(DieResultFilter::AtLeast(3));
        assert!(match_rolled_die(
            &roll(Some(3)),
            &at_least,
            &test_trigger_source_context(&state, source),
            &state
        ));
        assert!(match_rolled_die(
            &roll(Some(6)),
            &at_least,
            &test_trigger_source_context(&state, source),
            &state
        ));
        assert!(!match_rolled_die(
            &roll(Some(2)),
            &at_least,
            &test_trigger_source_context(&state, source),
            &state
        ));

        // CR 706.7: a numeric filter never fires on a non-numeric (planar) roll
        // whose result is None.
        assert!(!match_rolled_die(
            &roll(None),
            &exact_one,
            &test_trigger_source_context(&state, source),
            &state
        ));

        // A None filter is unaffected by a None result (any face, including planar).
        let none_filter =
            make_trigger(TriggerMode::RolledDieOnce).valid_target(TargetFilter::Controller);
        assert_eq!(none_filter.die_result, None);
        assert!(match_rolled_die(
            &roll(None),
            &none_filter,
            &test_trigger_source_context(&state, source),
            &state
        ));
        assert!(match_rolled_die(
            &roll(Some(1)),
            &none_filter,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn flipped_coin_matcher_filters_player_and_result() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Krark's Thumb".to_string(),
            Zone::Battlefield,
        );
        let mut trigger =
            make_trigger(TriggerMode::FlippedCoin).valid_target(TargetFilter::Controller);
        trigger.coin_flip_result = Some(CoinFlipResult::Won);

        assert!(match_flipped_coin(
            &GameEvent::CoinFlipped {
                player_id: PlayerId(0),
                won: true,
                reading: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(!match_flipped_coin(
            &GameEvent::CoinFlipped {
                player_id: PlayerId(0),
                won: false,
                reading: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(!match_flipped_coin(
            &GameEvent::CoinFlipped {
                player_id: PlayerId(1),
                won: true,
                reading: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
    }

    #[test]
    fn face_only_coin_is_neither_a_loss_nor_an_unknown_legacy_event() {
        use crate::types::ability::CoinFace;
        use crate::types::events::CoinFlipReading;

        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Karplusan Minotaur".to_string(),
            Zone::Battlefield,
        );
        let source = test_trigger_source_context(&state, source);
        let legacy: GameEvent =
            serde_json::from_str(r#"{"type":"CoinFlipped","data":{"player_id":0,"won":false}}"#)
                .expect("older events have no reading");
        assert!(matches!(
            legacy,
            GameEvent::CoinFlipped { reading: None, .. }
        ));

        let make_event = |reading| GameEvent::CoinFlipped {
            player_id: PlayerId(0),
            won: false,
            reading: Some(reading),
        };
        let tails = make_event(CoinFlipReading::FaceOnly {
            face: CoinFace::Tails,
            result: None,
        });
        let lost = make_event(CoinFlipReading::Called {
            result: CoinFlipResult::Lost,
        });
        let minotaur = crate::test_support::shared_card_db()
            .get_face_by_name("Karplusan Minotaur")
            .expect("printed loss observer");
        let trigger = minotaur
            .triggers
            .iter()
            .find(|trigger| trigger.coin_flip_result == Some(CoinFlipResult::Lost))
            .expect("Minotaur has a loss trigger");
        let mut unfiltered = trigger.clone();
        unfiltered.coin_flip_result = None;
        // CR 705.2: The unfiltered trigger sees the flip; a loss filter does not see tails.
        assert!(match_flipped_coin(&tails, &unfiltered, &source, &state));
        assert!(!match_flipped_coin(&tails, trigger, &source, &state));
        assert!(match_flipped_coin(&lost, trigger, &source, &state));
        assert!(match_flipped_coin(&legacy, trigger, &source, &state));
    }

    #[test]
    fn attached_trigger_matches_equipped_source_and_host_filter() {
        let mut state = setup();
        let equipment = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Inchblade Companion".to_string(),
            Zone::Battlefield,
        );
        let creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state.objects.get_mut(&equipment).unwrap().attached_to = Some(creature.into());

        let mut trigger = make_trigger(TriggerMode::Attached);
        trigger.valid_card = Some(TargetFilter::SelfRef);
        trigger.valid_target = Some(TargetFilter::Typed(TypedFilter::creature()));
        let event = GameEvent::Attached {
            attachment_id: equipment,
            target: TargetRef::Object(creature),
        };

        assert!(match_attached(
            &event,
            &trigger,
            &test_trigger_source_context(&state, equipment),
            &state
        ));
    }

    #[test]
    fn attached_trigger_rejects_wrong_host_filter() {
        let mut state = setup();
        let equipment = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Assimilation Aegis".to_string(),
            Zone::Battlefield,
        );
        let land = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        state.objects.get_mut(&equipment).unwrap().attached_to = Some(land.into());

        let mut trigger = make_trigger(TriggerMode::Attached);
        trigger.valid_card = Some(TargetFilter::SelfRef);
        trigger.valid_target = Some(TargetFilter::Typed(TypedFilter::creature()));
        let event = GameEvent::Attached {
            attachment_id: equipment,
            target: TargetRef::Object(land),
        };

        assert!(!match_attached(
            &event,
            &trigger,
            &test_trigger_source_context(&state, equipment),
            &state
        ));
    }

    #[test]
    fn attached_trigger_rejects_unrelated_equip_resolution() {
        let mut state = setup();
        let equipment = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Enormous Energy Blade".to_string(),
            Zone::Battlefield,
        );
        let other_equipment = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Other Equipment".to_string(),
            Zone::Battlefield,
        );
        let creature = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state.objects.get_mut(&equipment).unwrap().attached_to = Some(creature.into());

        let trigger = make_trigger(TriggerMode::Attached);
        let event = GameEvent::Attached {
            attachment_id: other_equipment,
            target: TargetRef::Object(creature),
        };

        assert!(!match_attached(
            &event,
            &trigger,
            &test_trigger_source_context(&state, equipment),
            &state
        ));
    }

    /// CR 701.3a Pattern 2: "Whenever an Aura becomes attached to ~" fires when
    /// an Aura (attachment_id) attaches to the trigger source (source_id).
    /// Cards: Bramble Elemental, Brood Keeper.
    #[test]
    fn attached_pattern2_fires_when_aura_attaches_to_host() {
        let mut state = setup();
        // host = Bramble Elemental (trigger source)
        let host = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bramble Elemental".to_string(),
            Zone::Battlefield,
        );
        // aura = some Aura card
        let aura = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Rancor".to_string(),
            Zone::Battlefield,
        );
        // Mark the aura as an Enchantment with Aura subtype
        {
            let obj = state.objects.get_mut(&aura).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.card_types.subtypes.push("Aura".to_string());
            obj.attached_to = Some(host.into());
        }

        // Trigger: valid_card = Aura attachment, valid_target = trigger source host.
        let mut trigger = make_trigger(TriggerMode::Attached);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::default().subtype("Aura".to_string()),
        ));
        trigger.valid_target = Some(TargetFilter::SelfRef);

        // Event: Attached event with the Aura as attachment and host as target
        let event = GameEvent::Attached {
            attachment_id: aura,
            target: TargetRef::Object(host),
        };
        assert!(
            match_attached(
                &event,
                &trigger,
                &test_trigger_source_context(&state, host),
                &state
            ),
            "Pattern 2 must fire when an Aura attaches to the trigger source"
        );

        // Should NOT fire if the aura attaches to a different host
        let other_host = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&aura).unwrap().attached_to = Some(other_host.into());
        let event_other = GameEvent::Attached {
            attachment_id: aura,
            target: TargetRef::Object(other_host),
        };
        assert!(
            !match_attached(
                &event_other,
                &trigger,
                &test_trigger_source_context(&state, host),
                &state
            ),
            "Pattern 2 must not fire when the Aura attaches to a different host"
        );

        trigger.valid_target = None;
        state.objects.get_mut(&aura).unwrap().attached_to = Some(host.into());
        assert!(
            !match_attached(
                &event,
                &trigger,
                &test_trigger_source_context(&state, host),
                &state
            ),
            "external attachment events must declare a host filter"
        );
    }

    /// CR 701.3a + CR 303.4b: "Whenever an Aura you control becomes attached to
    /// a creature you control" (Siona, Captain of the Pyleas) fires for an
    /// external Aura attaching to a matching object host, and never for a player
    /// host — an object host phrase cannot describe a player.
    #[test]
    fn attached_typed_host_fires_on_object_host_never_on_player_host() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Siona, Captain of the Pyleas".to_string(),
            Zone::Battlefield,
        );
        let host = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&host)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let aura = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Holy Strength".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&aura).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.card_types.subtypes.push("Aura".to_string());
            obj.attached_to = Some(host.into());
        }

        let mut trigger = make_trigger(TriggerMode::Attached);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::default()
                .subtype("Aura".to_string())
                .controller(ControllerRef::You),
        ));
        trigger.valid_target = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        let ctx = test_trigger_source_context(&state, source);

        let object_event = GameEvent::Attached {
            attachment_id: aura,
            target: TargetRef::Object(host),
        };
        assert!(
            match_attached(&object_event, &trigger, &ctx, &state),
            "an external Aura attaching to a matching object host must fire"
        );

        let curse = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Curse of the Pierced Heart".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&curse).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.card_types
                .subtypes
                .extend(["Aura".to_string(), "Curse".to_string()]);
            obj.attached_to = Some(AttachTarget::Player(PlayerId(0)));
        }
        let player_event = GameEvent::Attached {
            attachment_id: curse,
            target: TargetRef::Player(PlayerId(0)),
        };
        assert!(
            !match_attached(&player_event, &trigger, &ctx, &state),
            "an object host filter must never match a player host"
        );

        // Reach guard: a player-compatible host filter does match the same
        // player-host event, so the rejection above is the object-host check.
        // Synthetic filter: no printed attach trigger names a player host.
        trigger.valid_target = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::You),
        ));
        assert!(
            match_attached(&player_event, &trigger, &ctx, &state),
            "a controller-only host filter may match a player host"
        );
    }

    #[test]
    fn unattach_trigger_matches_explicit_unattached_event_and_host_filter() {
        let mut state = setup();
        let equipment = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bludgeon Brawl".to_string(),
            Zone::Battlefield,
        );
        let creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut trigger = make_trigger(TriggerMode::Unattach);
        trigger.valid_card = Some(TargetFilter::SelfRef);
        trigger.valid_target = Some(TargetFilter::Typed(TypedFilter::creature()));
        let event = GameEvent::Unattached {
            attachment_id: equipment,
            old_target: TargetRef::Object(creature),
            old_target_incarnation: None,
        };

        assert!(match_unattach(
            &event,
            &trigger,
            &test_trigger_source_context(&state, equipment),
            &state
        ));
    }

    #[test]
    fn unattach_trigger_rejects_wrong_old_host_filter() {
        let mut state = setup();
        let equipment = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bludgeon Brawl".to_string(),
            Zone::Battlefield,
        );
        let land = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        let mut trigger = make_trigger(TriggerMode::Unattach);
        trigger.valid_card = Some(TargetFilter::SelfRef);
        trigger.valid_target = Some(TargetFilter::Typed(TypedFilter::creature()));
        let event = GameEvent::Unattached {
            attachment_id: equipment,
            old_target: TargetRef::Object(land),
            old_target_incarnation: None,
        };

        assert!(!match_unattach(
            &event,
            &trigger,
            &test_trigger_source_context(&state, equipment),
            &state
        ));
    }

    #[test]
    fn unattach_trigger_matches_host_leaving_battlefield() {
        let mut state = setup();
        let equipment = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bludgeon Brawl".to_string(),
            Zone::Battlefield,
        );
        let creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state.objects.get_mut(&equipment).unwrap().attached_to = Some(creature.into());

        let mut trigger = make_trigger(TriggerMode::Unattach);
        trigger.valid_card = Some(TargetFilter::SelfRef);
        trigger.valid_target = Some(TargetFilter::Typed(TypedFilter::creature()));
        let event = GameEvent::ZoneChanged {
            object_id: creature,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(ZoneChangeRecord::test_minimal(
                creature,
                Some(Zone::Battlefield),
                Zone::Graveyard,
            )),
        };

        assert!(match_unattach(
            &event,
            &trigger,
            &test_trigger_source_context(&state, equipment),
            &state
        ));
    }

    #[test]
    fn elemental_bend_uses_latched_source_controller_after_source_leaves() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Avatar Aang".to_string(),
            Zone::Battlefield,
        );
        let source_context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            state.objects.get(&source).expect("trigger source"),
        );
        let live_source = state.objects.get_mut(&source).expect("trigger source");
        live_source.zone = Zone::Graveyard;
        live_source.controller = PlayerId(1);

        let trigger = make_trigger(TriggerMode::ElementalBend);
        assert!(match_elemental_bend(
            &GameEvent::Earthbend {
                source_id: source,
                controller: PlayerId(0),
            },
            &trigger,
            &source_context,
            &state,
        ));
        assert!(!match_elemental_bend(
            &GameEvent::Earthbend {
                source_id: source,
                controller: PlayerId(1),
            },
            &trigger,
            &source_context,
            &state,
        ));
    }

    #[test]
    fn land_played_valid_card_matches_origin_zone() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Rocco, Street Chef".to_string(),
            Zone::Battlefield,
        );
        let land = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Exiled Land".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        let mut trigger = make_trigger(TriggerMode::LandPlayed);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::land().properties(vec![FilterProp::InZone { zone: Zone::Exile }]),
        ));

        assert!(match_land_played(
            &GameEvent::LandPlayed {
                object_id: land,
                player_id: PlayerId(1),
                from_zone: Zone::Exile,
                linked_exile: Vec::new(),
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(!match_land_played(
            &GameEvent::LandPlayed {
                object_id: land,
                player_id: PlayerId(1),
                from_zone: Zone::Hand,
                linked_exile: Vec::new(),
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
    }

    #[test]
    fn linked_play_card_reads_only_the_observing_characteristic_set() {
        use crate::types::ability::{
            CharacteristicSetRef, CopyEffectInstanceRef, TriggerBaseSetInstanceRef,
            TriggerDefinitionOccurrenceRef, TriggerDefinitionRef, TriggerGrantInstanceRef,
        };

        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Linked observer".to_string(),
            Zone::Battlefield,
        );
        let context = test_trigger_source_context(&state, source);
        let mut trigger = make_trigger(TriggerMode::PlayCard);
        trigger.play_origin_qualifier = Some(PlayOriginQualifier::ExiledWithSource);
        let reference = |occurrence| TriggerDefinitionRef {
            source: context.identity.reference,
            occurrence,
        };
        let printed = reference(TriggerDefinitionOccurrenceRef::Printed {
            base_set: TriggerBaseSetInstanceRef(1),
            printed_index: 0,
        });
        let granted = reference(TriggerDefinitionOccurrenceRef::Granted {
            grant_instance: TriggerGrantInstanceRef(1),
        });
        let copy = |continuous_effect_id| CopyEffectInstanceRef {
            continuous_effect_id,
            modification_index: 0,
        };
        let copied = reference(TriggerDefinitionOccurrenceRef::CopiedValue {
            copy_effect: copy(1),
            copied_slot: 0,
            printed_origin: None,
        });
        let matches = |supplier, definition_ref: Option<&TriggerDefinitionRef>| {
            let event = GameEvent::LandPlayed {
                object_id: ObjectId(10),
                player_id: PlayerId(0),
                from_zone: Zone::Exile,
                linked_exile: vec![LinkedAbilitySource {
                    creator: context.identity.reference,
                    characteristic_set: supplier,
                }],
            };
            let reader = super::super::triggers::linked_play_reader(definition_ref);
            match_play_card(&event, &trigger, &context, &state, reader)
        };
        assert!(matches(CharacteristicSetRef::Own, Some(&printed)));
        assert!(!matches(CharacteristicSetRef::Own, Some(&granted)));
        assert!(!matches(CharacteristicSetRef::Own, None));
        assert!(matches(
            CharacteristicSetRef::Copied(copy(1)),
            Some(&copied)
        ));
        assert!(!matches(
            CharacteristicSetRef::Copied(copy(2)),
            Some(&copied)
        ));
        assert!(!matches(CharacteristicSetRef::Own, Some(&copied)));
    }

    // CR 601.1a + CR 701.18b: "Whenever you play a card" fires on BOTH casting a
    // spell and playing a land by the controller, and on nothing else. `match_play_card`
    // is the union of `match_spell_cast` and `match_land_played`.
    #[test]
    fn play_card_matches_spell_cast_and_land_played_by_controller() {
        let mut state = setup();
        // Source controlled by player 0; "you" → player 0.
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Recycle".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::PlayCard);
        trigger.valid_target = Some(TargetFilter::Controller);

        // Casting a spell counts as playing a card (CR 601.1a + CR 701.18b).
        let spell_event = GameEvent::SpellCast {
            card_id: CardId(10),
            controller: PlayerId(0),
            object_id: ObjectId(10),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        };
        assert!(match_play_card_without_reader(
            &spell_event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        // Copying a spell does not count as playing a card (CR 707.10).
        let copied_spell = GameEvent::SpellCopied {
            card_id: CardId(11),
            controller: PlayerId(0),
            object_id: ObjectId(11),
            original_id: ObjectId(10),
        };
        assert!(!match_play_card_without_reader(
            &copied_spell,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        // Playing a land counts as playing a card (CR 601.1a + CR 701.18b).
        let land = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        let land_event = GameEvent::LandPlayed {
            object_id: land,
            player_id: PlayerId(0),
            from_zone: Zone::Hand,
            linked_exile: Vec::new(),
        };
        assert!(match_play_card_without_reader(
            &land_event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        // An unrelated event does not fire the trigger.
        let unrelated = GameEvent::CardsDrawn {
            player_id: PlayerId(0),
            count: 1,
            hand_slot: None,
        };
        assert!(!match_play_card_without_reader(
            &unrelated,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    // CR 601.1a + CR 603.2: the "you" scope rejects another player's play.
    #[test]
    fn play_card_rejects_other_players_actions() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Recycle".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::PlayCard);
        trigger.valid_target = Some(TargetFilter::Controller);

        let opponent_spell = GameEvent::SpellCast {
            card_id: CardId(10),
            controller: PlayerId(1),
            object_id: ObjectId(10),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        };
        assert!(!match_play_card_without_reader(
            &opponent_spell,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        let land = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        let opponent_land = GameEvent::LandPlayed {
            object_id: land,
            player_id: PlayerId(1),
            from_zone: Zone::Hand,
            linked_exile: Vec::new(),
        };
        assert!(!match_play_card_without_reader(
            &opponent_land,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn become_monarch_trigger_filters_player_scope() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Custodi Lich".to_string(),
            Zone::Battlefield,
        );
        let controller_trigger = parse_trigger_line(
            "Whenever you become the monarch, target player sacrifices a creature of their choice.",
            "Custodi Lich",
        );
        let opponent_trigger = parse_trigger_line(
            "Whenever an opponent becomes the monarch, that player loses 2 life.",
            "Knights of the Black Rose",
        );
        let any_player_trigger = parse_trigger_line(
            "Whenever a player becomes the monarch, draw a card.",
            "Test Card",
        );
        let controller_event = GameEvent::MonarchChanged {
            player_id: PlayerId(0),
        };
        let opponent_event = GameEvent::MonarchChanged {
            player_id: PlayerId(1),
        };

        assert!(match_become_monarch(
            &controller_event,
            &controller_trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(!match_become_monarch(
            &opponent_event,
            &controller_trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(match_become_monarch(
            &opponent_event,
            &opponent_trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(!match_become_monarch(
            &controller_event,
            &opponent_trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(match_become_monarch(
            &controller_event,
            &any_player_trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
        assert!(match_become_monarch(
            &opponent_event,
            &any_player_trigger,
            &test_trigger_source_context(&state, source),
            &state,
        ));
    }

    #[test]
    fn city_of_traitors_another_land_excludes_source_land() {
        let mut state = setup();
        let city = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "City of Traitors".to_string(),
            Zone::Battlefield,
        );
        let other_land = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Ancient Tomb".to_string(),
            Zone::Battlefield,
        );
        let opponent_land = create_object(
            &mut state,
            CardId(12),
            PlayerId(1),
            "Opponent Land".to_string(),
            Zone::Battlefield,
        );
        for land in [city, other_land, opponent_land] {
            state
                .objects
                .get_mut(&land)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Land);
        }

        let trigger = parse_trigger_line(
            "When you play another land, sacrifice this land.",
            "City of Traitors",
        );

        assert!(!match_land_played(
            &GameEvent::LandPlayed {
                object_id: city,
                player_id: PlayerId(0),
                from_zone: Zone::Hand,
                linked_exile: Vec::new(),
            },
            &trigger,
            &test_trigger_source_context(&state, city),
            &state,
        ));
        assert!(match_land_played(
            &GameEvent::LandPlayed {
                object_id: other_land,
                player_id: PlayerId(0),
                from_zone: Zone::Hand,
                linked_exile: Vec::new(),
            },
            &trigger,
            &test_trigger_source_context(&state, city),
            &state,
        ));
        assert!(!match_land_played(
            &GameEvent::LandPlayed {
                object_id: opponent_land,
                player_id: PlayerId(1),
                from_zone: Zone::Hand,
                linked_exile: Vec::new(),
            },
            &trigger,
            &test_trigger_source_context(&state, city),
            &state,
        ));
    }

    #[test]
    fn becomes_plotted_matches_only_source_card() {
        let mut state = setup();
        let plotted = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Aloe Alchemist".to_string(),
            Zone::Exile,
        );
        let other = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Other Card".to_string(),
            Zone::Exile,
        );
        let trigger = make_trigger(TriggerMode::BecomesPlotted);

        assert!(match_becomes_plotted(
            &GameEvent::BecomesPlotted {
                object_id: plotted,
                player_id: PlayerId(0),
            },
            &trigger,
            &test_trigger_source_context(&state, plotted),
            &state
        ));
        assert!(!match_becomes_plotted(
            &GameEvent::BecomesPlotted {
                object_id: other,
                player_id: PlayerId(0),
            },
            &trigger,
            &test_trigger_source_context(&state, plotted),
            &state
        ));
    }

    #[test]
    fn keyword_ability_activation_matches_generic_controller_trigger() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Rangers' Aetherhive".to_string(),
            Zone::Battlefield,
        );
        let activated_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Another Exhaust Creature".to_string(),
            Zone::Battlefield,
        );
        let trigger = make_trigger(TriggerMode::KeywordAbilityActivated(AbilityTag::Exhaust));

        // Generic "you activate an exhaust ability" triggers may match a different source.
        assert!(match_keyword_ability_activated(
            &GameEvent::KeywordAbilityActivated {
                ability_tag: AbilityTag::Exhaust,
                player_id: PlayerId(0),
                source_id: activated_source,
                is_mana_ability: false,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
        // Wrong controller must not match.
        assert!(!match_keyword_ability_activated(
            &GameEvent::KeywordAbilityActivated {
                ability_tag: AbilityTag::Exhaust,
                player_id: PlayerId(1),
                source_id: activated_source,
                is_mana_ability: false,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
        // Wrong ability tag must not match.
        assert!(!match_keyword_ability_activated(
            &GameEvent::KeywordAbilityActivated {
                ability_tag: AbilityTag::Boast,
                player_id: PlayerId(0),
                source_id: source,
                is_mana_ability: false,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn keyword_ability_activation_valid_card_scopes_self_reference() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Herald of Anafenza".to_string(),
            Zone::Battlefield,
        );
        let other = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Abzan Falconer".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::KeywordAbilityActivated(AbilityTag::Outlast));
        trigger.valid_card = Some(TargetFilter::SelfRef);

        assert!(match_keyword_ability_activated(
            &GameEvent::KeywordAbilityActivated {
                ability_tag: AbilityTag::Outlast,
                player_id: PlayerId(0),
                source_id: source,
                is_mana_ability: false,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
        assert!(!match_keyword_ability_activated(
            &GameEvent::KeywordAbilityActivated {
                ability_tag: AbilityTag::Outlast,
                player_id: PlayerId(0),
                source_id: other,
                is_mana_ability: false,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    // --- CR 602.1 + CR 605.1a: generic non-mana ability activation matcher ---

    /// CR 602.1a + CR 603.2: a source filter whose `HasXInActivationCost`
    /// occurrences cannot all be bound to the activation's cost (one sits in a
    /// card-type population nested past the union budget) matches no source,
    /// even where the occurrences the walk did reach would have admitted it.
    /// The same filter within the budget binds and matches.
    #[test]
    fn ability_activation_incompletely_bound_cost_filter_fails_closed() {
        use crate::types::ability::{
            AbilityCost, CardTypeSetSource, QuantityRef, UNION_DEPTH_BUDGET,
        };

        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Watcher".to_string(),
            Zone::Battlefield,
        );
        let activated = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Activated Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&activated)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let not_x = || FilterProp::Not {
            prop: Box::new(FilterProp::HasXInActivationCost),
        };
        let trigger_at = |depth: u32| {
            let member = || CardTypeSetSource::Objects {
                filter: TargetFilter::Typed(TypedFilter::creature().properties(vec![not_x()])),
            };
            let mut population = member();
            for _ in 0..depth {
                population = CardTypeSetSource::any_of(vec![population, member()]).unwrap();
            }
            let mut trigger = make_trigger(TriggerMode::AbilityActivated);
            trigger.valid_card = Some(TargetFilter::Typed(TypedFilter::creature().properties(
                vec![
                    not_x(),
                    FilterProp::Cmc {
                        comparator: Comparator::LE,
                        value: QuantityExpr::Ref {
                            qty: QuantityRef::DistinctCardTypes { source: population },
                        },
                    },
                ],
            )));
            trigger
        };
        let fires = |trigger: &TriggerDefinition| {
            match_ability_activated(
                &GameEvent::AbilityActivated {
                    player_id: PlayerId(0),
                    source_id: activated,
                    kind: crate::types::events::ActivatedAbilityKind::Normal,
                    departed_source_lki: None,
                    trigger_state: crate::types::events::ActivationTriggerState::Pending,
                    stack_entry: None,
                    activation_cost: BoundActivationCost::Cost(Box::new(AbilityCost::Tap)),
                    loyalty_counters_removed: None,
                },
                trigger,
                &test_trigger_source_context(&state, source),
                &state,
            )
        };

        assert!(
            fires(&trigger_at(2)),
            "a fully bound filter admits a creature whose activation had no {{X}}"
        );
        assert!(
            !fires(&trigger_at(UNION_DEPTH_BUDGET)),
            "an incompletely bound filter matches no source"
        );
    }

    #[test]
    fn ability_activation_a_player_scope_matches_every_player() {
        // Burning-Tree Shaman: "Whenever a player activates an ability …" —
        // no valid_target filter, so every player's activation triggers.
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Burning-Tree Shaman".to_string(),
            Zone::Battlefield,
        );
        let activated = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Creature".to_string(),
            Zone::Battlefield,
        );
        let trigger = make_trigger(TriggerMode::AbilityActivated);

        // Opponent's activation fires.
        assert!(match_ability_activated(
            &GameEvent::AbilityActivated {
                player_id: PlayerId(1),
                source_id: activated,
                kind: crate::types::events::ActivatedAbilityKind::Normal,
                departed_source_lki: None,
                trigger_state: crate::types::events::ActivationTriggerState::Pending,
                stack_entry: None,
                activation_cost: crate::types::events::BoundActivationCost::Unknown,
                loyalty_counters_removed: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
        // Own activation also fires.
        assert!(match_ability_activated(
            &GameEvent::AbilityActivated {
                player_id: PlayerId(0),
                source_id: activated,
                kind: crate::types::events::ActivatedAbilityKind::Normal,
                departed_source_lki: None,
                trigger_state: crate::types::events::ActivationTriggerState::Pending,
                stack_entry: None,
                activation_cost: crate::types::events::BoundActivationCost::Unknown,
                loyalty_counters_removed: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn ability_activation_an_opponent_scope_filters_by_controller() {
        // Flamescroll Celebrant: "Whenever an opponent activates an ability …"
        // — valid_target scopes the activator to opponents of the source's
        // controller.
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Flamescroll Celebrant".to_string(),
            Zone::Battlefield,
        );
        let activated = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Creature".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::AbilityActivated);
        trigger.valid_target = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::Opponent),
        ));

        // Opponent activation fires.
        assert!(match_ability_activated(
            &GameEvent::AbilityActivated {
                player_id: PlayerId(1),
                source_id: activated,
                kind: crate::types::events::ActivatedAbilityKind::Normal,
                departed_source_lki: None,
                trigger_state: crate::types::events::ActivationTriggerState::Pending,
                stack_entry: None,
                activation_cost: crate::types::events::BoundActivationCost::Unknown,
                loyalty_counters_removed: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
        // Own activation must NOT fire.
        assert!(!match_ability_activated(
            &GameEvent::AbilityActivated {
                player_id: PlayerId(0),
                source_id: activated,
                kind: crate::types::events::ActivatedAbilityKind::Normal,
                departed_source_lki: None,
                trigger_state: crate::types::events::ActivationTriggerState::Pending,
                stack_entry: None,
                activation_cost: crate::types::events::BoundActivationCost::Unknown,
                loyalty_counters_removed: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    /// CR 603.10: an activation already observed at its boundary is refused by
    /// every later collector; a legacy event without the field decodes as
    /// `Pending` and is observed once.
    #[test]
    fn ability_activation_collected_at_its_boundary_is_not_matched_again() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Elrond".to_string(),
            Zone::Battlefield,
        );
        let activated = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Dork".to_string(),
            Zone::Battlefield,
        );
        let trigger = make_trigger(TriggerMode::AbilityActivated);
        let context = test_trigger_source_context(&state, source);
        for observers in [
            crate::types::events::ActivationObservers::Unbound,
            crate::types::events::ActivationObservers::Bound,
        ] {
            let collected = GameEvent::AbilityActivated {
                player_id: PlayerId(0),
                source_id: activated,
                kind: crate::types::events::ActivatedAbilityKind::Mana,
                departed_source_lki: None,
                trigger_state:
                    crate::types::events::ActivationTriggerState::CollectedAtActivation {
                        observers,
                    },
                stack_entry: None,
                activation_cost: crate::types::events::BoundActivationCost::Unknown,
                loyalty_counters_removed: None,
            };
            assert!(!match_ability_activated(
                &collected, &trigger, &context, &state
            ));
            // The state survives a serialization round trip.
            let restored: GameEvent =
                serde_json::from_value(serde_json::to_value(&collected).unwrap()).unwrap();
            assert_eq!(restored, collected);
            assert!(!match_ability_activated(
                &restored, &trigger, &context, &state
            ));
        }
        // A legacy event (no field) is Pending and matches.
        let legacy: GameEvent = serde_json::from_value(serde_json::json!({
            "type": "AbilityActivated",
            "data": { "player_id": 0, "source_id": activated.0, "kind": "Mana" }
        }))
        .unwrap();
        assert!(match_ability_activated(&legacy, &trigger, &context, &state));
    }

    #[test]
    fn ability_activation_rejects_unrelated_event() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Burning-Tree Shaman".to_string(),
            Zone::Battlefield,
        );
        let trigger = make_trigger(TriggerMode::AbilityActivated);
        // SpellCast is a different family — must not match.
        assert!(!match_ability_activated(
            &GameEvent::SpellCast {
                card_id: CardId(2),
                controller: PlayerId(1),
                object_id: ObjectId(99),
                cast_mana_value: None,
                cast_mana_spent: None,
                cast_incarnation: None,
                linked_exile: Vec::new(),
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    // --- CR 606.2: loyalty-ability-activated matcher ---

    /// Create a planeswalker object on the battlefield with the given subtype
    /// (e.g. "Chandra") under `owner`.
    fn create_pw_with_subtype(
        state: &mut GameState,
        owner: PlayerId,
        name: &str,
        subtype: &str,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(99),
            owner,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Planeswalker);
        obj.card_types.subtypes.push(subtype.to_string());
        id
    }

    /// CR 606.2 + CR 205.3j: Chandra's Regulator / Keral Keep Disciples —
    /// activating a loyalty ability of a Chandra planeswalker the source's
    /// controller controls fires the trigger.
    #[test]
    fn loyalty_ability_activation_chandra_subtype_fires() {
        let mut state = setup();
        let regulator = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Chandra's Regulator".to_string(),
            Zone::Battlefield,
        );
        let chandra =
            create_pw_with_subtype(&mut state, PlayerId(0), "Chandra, Acolyte", "Chandra");
        let mut trigger = make_trigger(TriggerMode::LoyaltyAbilityActivated);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Planeswalker).subtype("Chandra".to_string()),
        ));

        assert!(match_loyalty_ability_activated(
            &GameEvent::AbilityActivated {
                player_id: PlayerId(0),
                source_id: chandra,
                kind: crate::types::events::ActivatedAbilityKind::Loyalty,
                departed_source_lki: None,
                trigger_state: crate::types::events::ActivationTriggerState::Pending,
                stack_entry: None,
                activation_cost: crate::types::events::BoundActivationCost::Unknown,
                loyalty_counters_removed: None,
            },
            &trigger,
            &test_trigger_source_context(&state, regulator),
            &state
        ));
    }

    /// CR 606.2 + CR 109.5: an unqualified loyalty-activation trigger accepts
    /// any loyalty ability activated by its controller, while still rejecting
    /// an ordinary activated ability from the same planeswalker.
    #[test]
    fn loyalty_ability_activation_without_card_filter_accepts_any_loyalty_kind() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Unqualified Loyalty Trigger".to_string(),
            Zone::Battlefield,
        );
        let planeswalker =
            create_pw_with_subtype(&mut state, PlayerId(0), "Jace, the Mind", "Jace");
        let trigger = make_trigger(TriggerMode::LoyaltyAbilityActivated);

        assert!(match_loyalty_ability_activated(
            &GameEvent::AbilityActivated {
                player_id: PlayerId(0),
                source_id: planeswalker,
                kind: crate::types::events::ActivatedAbilityKind::Loyalty,
                departed_source_lki: None,
                trigger_state: crate::types::events::ActivationTriggerState::Pending,
                stack_entry: None,
                activation_cost: crate::types::events::BoundActivationCost::Unknown,
                loyalty_counters_removed: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
        assert!(!match_loyalty_ability_activated(
            &GameEvent::AbilityActivated {
                player_id: PlayerId(0),
                source_id: planeswalker,
                kind: crate::types::events::ActivatedAbilityKind::Normal,
                departed_source_lki: None,
                trigger_state: crate::types::events::ActivationTriggerState::Pending,
                stack_entry: None,
                activation_cost: crate::types::events::BoundActivationCost::Unknown,
                loyalty_counters_removed: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    /// CR 606.2: a loyalty ability of a NON-Chandra planeswalker does not fire.
    #[test]
    fn loyalty_ability_activation_non_chandra_does_not_fire() {
        let mut state = setup();
        let regulator = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Chandra's Regulator".to_string(),
            Zone::Battlefield,
        );
        let jace = create_pw_with_subtype(&mut state, PlayerId(0), "Jace, the Mind", "Jace");
        let mut trigger = make_trigger(TriggerMode::LoyaltyAbilityActivated);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Planeswalker).subtype("Chandra".to_string()),
        ));

        assert!(!match_loyalty_ability_activated(
            &GameEvent::AbilityActivated {
                player_id: PlayerId(0),
                source_id: jace,
                kind: crate::types::events::ActivatedAbilityKind::Loyalty,
                departed_source_lki: None,
                trigger_state: crate::types::events::ActivationTriggerState::Pending,
                stack_entry: None,
                activation_cost: crate::types::events::BoundActivationCost::Unknown,
                loyalty_counters_removed: None,
            },
            &trigger,
            &test_trigger_source_context(&state, regulator),
            &state
        ));
    }

    /// CR 606.2: a NON-loyalty activated ability (kind == Normal) never fires
    /// the loyalty matcher, even on a Chandra planeswalker.
    #[test]
    fn loyalty_ability_activation_normal_kind_does_not_fire() {
        let mut state = setup();
        let regulator = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Chandra's Regulator".to_string(),
            Zone::Battlefield,
        );
        let chandra =
            create_pw_with_subtype(&mut state, PlayerId(0), "Chandra, Acolyte", "Chandra");
        let mut trigger = make_trigger(TriggerMode::LoyaltyAbilityActivated);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Planeswalker).subtype("Chandra".to_string()),
        ));

        assert!(!match_loyalty_ability_activated(
            &GameEvent::AbilityActivated {
                player_id: PlayerId(0),
                source_id: chandra,
                kind: crate::types::events::ActivatedAbilityKind::Normal,
                departed_source_lki: None,
                trigger_state: crate::types::events::ActivationTriggerState::Pending,
                stack_entry: None,
                activation_cost: crate::types::events::BoundActivationCost::Unknown,
                loyalty_counters_removed: None,
            },
            &trigger,
            &test_trigger_source_context(&state, regulator),
            &state
        ));
    }

    /// CR 109.5: "you" = the controller of the trigger source. An opponent
    /// activating the loyalty ability does not fire the controller's trigger.
    #[test]
    fn loyalty_ability_activation_opponent_activator_does_not_fire() {
        let mut state = setup();
        let regulator = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Chandra's Regulator".to_string(),
            Zone::Battlefield,
        );
        let chandra =
            create_pw_with_subtype(&mut state, PlayerId(1), "Chandra, Acolyte", "Chandra");
        let mut trigger = make_trigger(TriggerMode::LoyaltyAbilityActivated);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Planeswalker).subtype("Chandra".to_string()),
        ));

        // Opponent (PlayerId(1)) activates — regulator's controller is P0, so no fire.
        assert!(!match_loyalty_ability_activated(
            &GameEvent::AbilityActivated {
                player_id: PlayerId(1),
                source_id: chandra,
                kind: crate::types::events::ActivatedAbilityKind::Loyalty,
                departed_source_lki: None,
                trigger_state: crate::types::events::ActivationTriggerState::Pending,
                stack_entry: None,
                activation_cost: crate::types::events::BoundActivationCost::Unknown,
                loyalty_counters_removed: None,
            },
            &trigger,
            &test_trigger_source_context(&state, regulator),
            &state
        ));
    }

    /// CR 102.3 + CR 109.5: actor filters use controller-relative team relations.
    #[test]
    fn loyalty_ability_activation_actor_scopes_and_event_guards() {
        let mut scenario = crate::game::scenario::GameScenario::new_with_format(
            crate::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        let source = scenario
            .add_creature(PlayerId(0), "Scope source", 3, 3)
            .id();
        let walker = scenario
            .add_creature(PlayerId(2), "Walker", 0, 0)
            .as_planeswalker_with_loyalty("Chandra", 5)
            .id();
        let other = scenario
            .add_creature(PlayerId(2), "Other walker", 0, 0)
            .as_planeswalker_with_loyalty("Jace", 5)
            .id();
        let runner = scenario.build();
        let state = runner.state();
        let context = test_trigger_source_context(state, source);
        let mut trigger = make_trigger(TriggerMode::LoyaltyAbilityActivated);
        for (scope, expected) in [
            (Some(TargetFilter::Controller), [true, false, false]),
            (None, [true, false, false]),
            (Some(TargetFilter::Player), [true, true, true]),
            (
                Some(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::Opponent),
                )),
                [false, false, true],
            ),
        ] {
            trigger.valid_target = scope;
            for (actor, wanted) in expected.into_iter().enumerate() {
                let mut event = GameEvent::AbilityActivated {
                    player_id: PlayerId(actor as u8),
                    source_id: walker,
                    kind: crate::types::events::ActivatedAbilityKind::Loyalty,
                    departed_source_lki: None,
                    trigger_state: crate::types::events::ActivationTriggerState::Pending,
                    stack_entry: None,
                    activation_cost: crate::types::events::BoundActivationCost::Unknown,
                    loyalty_counters_removed: None,
                };
                assert_eq!(
                    match_loyalty_ability_activated(&event, &trigger, &context, state),
                    wanted
                );
                if wanted {
                    trigger.valid_card = Some(TargetFilter::Typed(
                        TypedFilter::new(TypeFilter::Planeswalker).subtype("Chandra".to_string()),
                    ));
                    assert!(match_loyalty_ability_activated(
                        &event, &trigger, &context, state
                    ));
                    if let GameEvent::AbilityActivated { source_id, .. } = &mut event {
                        *source_id = other;
                    }
                    assert!(!match_loyalty_ability_activated(
                        &event, &trigger, &context, state
                    ));
                    if let GameEvent::AbilityActivated { source_id, .. } = &mut event {
                        *source_id = walker;
                    }
                    trigger.valid_card = None;
                    // Every guard negative has its matching pending Loyalty positive.
                    for kind in [
                        crate::types::events::ActivatedAbilityKind::Normal,
                        crate::types::events::ActivatedAbilityKind::Mana,
                    ] {
                        if let GameEvent::AbilityActivated {
                            kind: event_kind, ..
                        } = &mut event
                        {
                            *event_kind = kind;
                        }
                        assert!(!match_loyalty_ability_activated(
                            &event, &trigger, &context, state
                        ));
                    }
                    if let GameEvent::AbilityActivated {
                        kind,
                        trigger_state,
                        ..
                    } = &mut event
                    {
                        *kind = crate::types::events::ActivatedAbilityKind::Loyalty;
                        *trigger_state =
                            crate::types::events::ActivationTriggerState::CollectedAtActivation {
                                observers: crate::types::events::ActivationObservers::Bound,
                            };
                    }
                    assert!(!match_loyalty_ability_activated(
                        &event, &trigger, &context, state
                    ));
                }
            }
        }
    }

    /// CR 303.4b + CR 303.4m: Elspeth's / Rowan's Talent — the loyalty ability of
    /// the ENCHANTED planeswalker fires; a different (non-host) planeswalker does
    /// not. `valid_card == AttachedTo` resolves against the aura's host.
    #[test]
    fn loyalty_ability_activation_enchanted_host_fires_non_host_does_not() {
        let mut state = setup();
        let host = create_pw_with_subtype(&mut state, PlayerId(0), "Host Walker", "Elspeth");
        let other = create_pw_with_subtype(&mut state, PlayerId(0), "Other Walker", "Jace");
        let talent = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Elspeth's Talent".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&talent).unwrap().attached_to =
            Some(crate::game::game_object::AttachTarget::Object(host));
        let mut trigger = make_trigger(TriggerMode::LoyaltyAbilityActivated);
        trigger.valid_card = Some(TargetFilter::AttachedTo);

        for actor_scope in [Some(TargetFilter::Controller), None] {
            trigger.valid_target = actor_scope;
            state.objects.get_mut(&host).unwrap().controller = PlayerId(0);
            let event = |player_id, source_id| GameEvent::AbilityActivated {
                player_id,
                source_id,
                kind: crate::types::events::ActivatedAbilityKind::Loyalty,
                departed_source_lki: None,
                trigger_state: crate::types::events::ActivationTriggerState::Pending,
                stack_entry: None,
                activation_cost: crate::types::events::BoundActivationCost::Unknown,
                loyalty_counters_removed: None,
            };
            let matches = |state: &GameState, player, source| {
                match_loyalty_ability_activated(
                    &event(player, source),
                    &trigger,
                    &test_trigger_source_context(state, talent),
                    state,
                )
            };
            // CR 303.4b + CR 109.5: the host positive guards both boundaries.
            assert!(matches(&state, PlayerId(0), host));
            assert!(!matches(&state, PlayerId(0), other));
            // Preserve Aura controller and attachment; the actor alone differs.
            state.objects.get_mut(&host).unwrap().controller = PlayerId(1);
            assert!(!matches(&state, PlayerId(1), host));
        }
    }

    #[test]
    fn attacks_trigger_filters_defender_and_splits_matching_attackers() {
        let mut state = setup();
        let decree = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Marchesa's Decree".to_string(),
            Zone::Battlefield,
        );
        let attacker_to_player = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Attacker A".to_string(),
            Zone::Battlefield,
        );
        let attacker_to_planeswalker = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Attacker B".to_string(),
            Zone::Battlefield,
        );
        let own_attacker_elsewhere = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Own Attacker".to_string(),
            Zone::Battlefield,
        );
        let planeswalker = create_object(
            &mut state,
            CardId(5),
            PlayerId(0),
            "Planeswalker".to_string(),
            Zone::Battlefield,
        );
        for id in [
            attacker_to_player,
            attacker_to_planeswalker,
            own_attacker_elsewhere,
        ] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        let mut trigger = make_trigger(TriggerMode::Attacks);
        trigger.valid_card = Some(TargetFilter::Typed(TypedFilter::creature()));
        trigger.valid_target = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::You),
        ));
        trigger.attack_target_filter =
            Some(crate::types::triggers::AttackTargetFilter::PlayerOrPlaneswalker);

        let event = GameEvent::AttackersDeclared {
            attacker_ids: vec![
                attacker_to_player,
                attacker_to_planeswalker,
                own_attacker_elsewhere,
            ],
            defending_player: PlayerId(0),
            attacks: vec![
                (
                    attacker_to_player,
                    crate::game::combat::AttackTarget::Player(PlayerId(0)),
                ),
                (
                    attacker_to_planeswalker,
                    crate::game::combat::AttackTarget::Planeswalker(planeswalker),
                ),
                (
                    own_attacker_elsewhere,
                    crate::game::combat::AttackTarget::Player(PlayerId(1)),
                ),
            ],
            declaration_records: Vec::new(),
        };

        let matched = matching_attack_events(
            &event,
            &trigger,
            &test_trigger_source_context(&state, decree),
            &state,
        );
        assert_eq!(matched.len(), 2);
        assert!(matched.iter().all(|event| matches!(
            event,
            GameEvent::AttackersDeclared { attacker_ids, .. } if attacker_ids.len() == 1
        )));
    }

    #[test]
    fn attacks_trigger_matches_player_host_for_attached_to_target() {
        let mut state = setup();
        let curse = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Curse".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&curse).unwrap().attached_to =
            Some(AttachTarget::Player(PlayerId(1)));

        let attacker = create_object(
            &mut state,
            CardId(12),
            PlayerId(0),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut trigger = make_trigger(TriggerMode::Attacks);
        trigger.valid_card = Some(TargetFilter::Typed(TypedFilter::creature()));
        trigger.valid_target = Some(TargetFilter::AttachedTo);

        let enchanted_player_event = GameEvent::AttackersDeclared {
            attacker_ids: vec![attacker],
            defending_player: PlayerId(1),
            attacks: vec![(
                attacker,
                crate::game::combat::AttackTarget::Player(PlayerId(1)),
            )],
            declaration_records: Vec::new(),
        };
        assert!(match_attacks(
            &enchanted_player_event,
            &trigger,
            &test_trigger_source_context(&state, curse),
            &state
        ));

        let other_player_event = GameEvent::AttackersDeclared {
            attacker_ids: vec![attacker],
            defending_player: PlayerId(0),
            attacks: vec![(
                attacker,
                crate::game::combat::AttackTarget::Player(PlayerId(0)),
            )],
            declaration_records: Vec::new(),
        };
        assert!(!match_attacks(
            &other_player_event,
            &trigger,
            &test_trigger_source_context(&state, curse),
            &state
        ));
    }

    /// CR 508.3b: "Whenever [player] is attacked" with no attacker filter.
    /// Regression test for the fix where `attacker_matches` returned false when
    /// `valid_card` and `valid_source` are both None but `valid_target` is set.
    #[test]
    fn attacks_trigger_matches_any_attacker_when_only_valid_target_set() {
        let mut state = setup();
        let curse = create_object(
            &mut state,
            CardId(13),
            PlayerId(0),
            "Curse of Vitality".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&curse).unwrap().attached_to =
            Some(AttachTarget::Player(PlayerId(1)));

        let attacker = create_object(
            &mut state,
            CardId(14),
            PlayerId(0),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // No valid_card, no valid_source — only valid_target = AttachedTo.
        // CR 508.3b: attack_target_filter restricts to player-only attacks.
        let mut trigger = make_trigger(TriggerMode::Attacks);
        trigger.valid_target = Some(TargetFilter::AttachedTo);
        trigger.attack_target_filter = Some(crate::types::triggers::AttackTargetFilter::Player);

        // Positive: attacker attacks the enchanted player (P1).
        let enchanted_player_event = GameEvent::AttackersDeclared {
            attacker_ids: vec![attacker],
            defending_player: PlayerId(1),
            attacks: vec![(
                attacker,
                crate::game::combat::AttackTarget::Player(PlayerId(1)),
            )],
            declaration_records: Vec::new(),
        };
        assert!(match_attacks(
            &enchanted_player_event,
            &trigger,
            &test_trigger_source_context(&state, curse),
            &state
        ));

        // Negative: attacker attacks a different player (P0).
        let other_player_event = GameEvent::AttackersDeclared {
            attacker_ids: vec![attacker],
            defending_player: PlayerId(0),
            attacks: vec![(
                attacker,
                crate::game::combat::AttackTarget::Player(PlayerId(0)),
            )],
            declaration_records: Vec::new(),
        };
        assert!(!match_attacks(
            &other_player_event,
            &trigger,
            &test_trigger_source_context(&state, curse),
            &state
        ));

        // Deduplication: two creatures attack the same enchanted player —
        // CR 508.3b says the trigger fires only once.
        let attacker2 = create_object(
            &mut state,
            CardId(15),
            PlayerId(0),
            "Attacker2".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&attacker2)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let two_attackers_event = GameEvent::AttackersDeclared {
            attacker_ids: vec![attacker, attacker2],
            defending_player: PlayerId(1),
            attacks: vec![
                (
                    attacker,
                    crate::game::combat::AttackTarget::Player(PlayerId(1)),
                ),
                (
                    attacker2,
                    crate::game::combat::AttackTarget::Player(PlayerId(1)),
                ),
            ],
            declaration_records: Vec::new(),
        };
        let events = matching_attack_events(
            &two_attackers_event,
            &trigger,
            &test_trigger_source_context(&state, curse),
            &state,
        );
        assert_eq!(
            events.len(),
            1,
            "CR 508.3b: 'whenever [player] is attacked' triggers once, not per creature"
        );

        // Negative: attacking a planeswalker controlled by the enchanted player
        // should NOT fire the trigger (attack_target_filter = Player).
        let pw = create_object(
            &mut state,
            CardId(16),
            PlayerId(1),
            "Planeswalker".to_string(),
            Zone::Battlefield,
        );
        let pw_attack_event = GameEvent::AttackersDeclared {
            attacker_ids: vec![attacker],
            defending_player: PlayerId(1),
            attacks: vec![(
                attacker,
                crate::game::combat::AttackTarget::Planeswalker(pw),
            )],
            declaration_records: Vec::new(),
        };
        assert!(
            !match_attacks(
                &pw_attack_event,
                &trigger,
                &test_trigger_source_context(&state, curse),
                &state
            ),
            "attacking a planeswalker should not fire 'enchanted player is attacked'"
        );
    }

    #[test]
    fn room_door_unlock_events_match_existing_trigger_modes() {
        let mut state = setup();
        let room = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Test Room".to_string(),
            Zone::Battlefield,
        );

        let unlock_trigger = make_trigger(TriggerMode::UnlockDoor);
        let partial_unlock_event = GameEvent::RoomDoorUnlocked {
            player_id: PlayerId(0),
            object_id: room,
            door: RoomDoor::Left,
            fully_unlocked: false,
        };
        assert!(match_unlock_door(
            &partial_unlock_event,
            &unlock_trigger,
            &test_trigger_source_context(&state, room),
            &state
        ));

        let fully_unlock_trigger = make_trigger(TriggerMode::FullyUnlock);
        assert!(!match_fully_unlock(
            &partial_unlock_event,
            &fully_unlock_trigger,
            &test_trigger_source_context(&state, room),
            &state
        ));

        let fully_unlock_event = GameEvent::RoomDoorUnlocked {
            player_id: PlayerId(0),
            object_id: room,
            door: RoomDoor::Right,
            fully_unlocked: true,
        };
        assert!(match_fully_unlock(
            &fully_unlock_event,
            &fully_unlock_trigger,
            &test_trigger_source_context(&state, room),
            &state
        ));
    }

    #[test]
    fn fully_unlock_room_trigger_matches_observer_with_room_filter() {
        let mut state = setup();
        let room = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Test Room".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&room).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.card_types.subtypes.push("Room".to_string());
        }
        let observer = create_object(
            &mut state,
            CardId(21),
            PlayerId(0),
            "Entity Tracker".to_string(),
            Zone::Battlefield,
        );

        let mut trigger = make_trigger(TriggerMode::FullyUnlock);
        trigger.valid_target = Some(TargetFilter::Controller);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::default().subtype("Room".to_string()),
        ));
        let fully_unlock_event = GameEvent::RoomDoorUnlocked {
            player_id: PlayerId(0),
            object_id: room,
            door: RoomDoor::Right,
            fully_unlocked: true,
        };
        assert!(match_fully_unlock(
            &fully_unlock_event,
            &trigger,
            &test_trigger_source_context(&state, observer),
            &state
        ));

        let opponent_unlock_event = GameEvent::RoomDoorUnlocked {
            player_id: PlayerId(1),
            object_id: room,
            door: RoomDoor::Right,
            fully_unlocked: true,
        };
        assert!(!match_fully_unlock(
            &opponent_unlock_event,
            &trigger,
            &test_trigger_source_context(&state, observer),
            &state
        ));
    }

    fn zone_changed_event(
        object_id: ObjectId,
        from: Zone,
        to: Zone,
        core_types: Vec<CoreType>,
        subtypes: Vec<&str>,
    ) -> GameEvent {
        GameEvent::ZoneChanged {
            object_id,
            from: Some(from),
            to,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                name: "Test Object".to_string(),
                core_types,
                subtypes: subtypes.into_iter().map(str::to_string).collect(),
                ..ZoneChangeRecord::test_minimal(object_id, Some(from), to)
            }),
        }
    }

    #[test]
    fn changes_zone_etb_matches() {
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::ChangesZone);
        // Origin: any (None means any), Destination: Battlefield
        trigger.destination = Some(Zone::Battlefield);

        let event = zone_changed_event(
            ObjectId(5),
            Zone::Hand,
            Zone::Battlefield,
            Vec::new(),
            Vec::new(),
        );
        assert!(match_changes_zone(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn match_changes_zone_disjunctive() {
        use crate::types::ability::{OriginConstraint, ZoneChangeClause};

        let state = setup();
        let mut trigger = make_trigger(TriggerMode::ChangesZone);
        // CR 603.6: Syr Konrad's three-clause disjunction.
        trigger.zone_change_clauses = vec![
            // Clause 1: another creature dies (battlefield -> graveyard).
            ZoneChangeClause {
                origin: OriginConstraint::Equals(Zone::Battlefield),
                destination: Some(Zone::Graveyard),
                destination_constraint: DestinationConstraint::Any,
                valid_card: None,
            },
            // Clause 2: a creature card put into a graveyard from anywhere
            // other than the battlefield.
            ZoneChangeClause {
                origin: OriginConstraint::NotEquals(Zone::Battlefield),
                destination: Some(Zone::Graveyard),
                destination_constraint: DestinationConstraint::Any,
                valid_card: None,
            },
            // Clause 3: a creature card leaves the graveyard (any destination).
            ZoneChangeClause {
                origin: OriginConstraint::Equals(Zone::Graveyard),
                destination: None,
                destination_constraint: DestinationConstraint::Any,
                valid_card: None,
            },
        ];

        // Clause 1: dies in combat.
        let dies = zone_changed_event(
            ObjectId(5),
            Zone::Battlefield,
            Zone::Graveyard,
            vec![CoreType::Creature],
            Vec::new(),
        );
        assert!(match_changes_zone(
            &dies,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));

        // Clause 2: milled from library into graveyard.
        let milled = zone_changed_event(
            ObjectId(6),
            Zone::Library,
            Zone::Graveyard,
            vec![CoreType::Creature],
            Vec::new(),
        );
        assert!(match_changes_zone(
            &milled,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));

        // Clause 3: creature card leaves the graveyard for the hand.
        let leaves_graveyard = zone_changed_event(
            ObjectId(7),
            Zone::Graveyard,
            Zone::Hand,
            vec![CoreType::Creature],
            Vec::new(),
        );
        assert!(match_changes_zone(
            &leaves_graveyard,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));

        // Matches no clause: a creature enters the battlefield from hand.
        let etb = zone_changed_event(
            ObjectId(8),
            Zone::Hand,
            Zone::Battlefield,
            vec![CoreType::Creature],
            Vec::new(),
        );
        assert!(!match_changes_zone(
            &etb,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));

        // Implicit `from = None` guard: a token created directly in the
        // graveyard must NOT satisfy clause 2's `NotEquals(Battlefield)`.
        let created_in_graveyard = GameEvent::ZoneChanged {
            object_id: ObjectId(9),
            from: None,
            to: Zone::Graveyard,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                core_types: vec![CoreType::Creature],
                ..ZoneChangeRecord::test_minimal(ObjectId(9), None, Zone::Graveyard)
            }),
        };
        assert!(!match_changes_zone(
            &created_in_graveyard,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn match_changes_zone_clause_origin_one_of_excluding_graveyard_and_exile() {
        use crate::types::ability::{OriginConstraint, ZoneChangeClause};

        let state = setup();
        let mut trigger = make_trigger(TriggerMode::ChangesZone);
        // CR 603.6a + CR 603.2: "Name Sticker" Goblin's "enters from anywhere
        // other than a graveyard or exile" is modeled with the existing
        // positive source-zone set over every concrete zone except Graveyard
        // and Exile. `from = None` (token creation, CR 111.1) still rejects.
        trigger.zone_change_clauses = vec![ZoneChangeClause {
            origin: OriginConstraint::OneOf(vec![
                Zone::Library,
                Zone::Hand,
                Zone::Battlefield,
                Zone::Stack,
                Zone::Command,
            ]),
            destination: Some(Zone::Battlefield),
            destination_constraint: DestinationConstraint::Any,
            valid_card: None,
        }];

        // Hand → Battlefield: Hand is in the allowed set, must match.
        let from_hand = zone_changed_event(
            ObjectId(5),
            Zone::Hand,
            Zone::Battlefield,
            Vec::new(),
            Vec::new(),
        );
        assert!(match_changes_zone(
            &from_hand,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));

        // Library → Battlefield: Library is in the allowed set, must match.
        let from_library = zone_changed_event(
            ObjectId(6),
            Zone::Library,
            Zone::Battlefield,
            Vec::new(),
            Vec::new(),
        );
        assert!(match_changes_zone(
            &from_library,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));

        // Graveyard → Battlefield: Graveyard is not in the allowed set, must NOT match.
        let from_graveyard = zone_changed_event(
            ObjectId(7),
            Zone::Graveyard,
            Zone::Battlefield,
            Vec::new(),
            Vec::new(),
        );
        assert!(!match_changes_zone(
            &from_graveyard,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));

        // Exile → Battlefield: Exile is not in the allowed set, must NOT match.
        let from_exile = zone_changed_event(
            ObjectId(8),
            Zone::Exile,
            Zone::Battlefield,
            Vec::new(),
            Vec::new(),
        );
        assert!(!match_changes_zone(
            &from_exile,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));

        // None → Battlefield: token created directly on the battlefield
        // (CR 111.1). `OriginConstraint::OneOf` only matches concrete
        // `Some(zone)` origins, so it rejects `None`.
        let from_none = GameEvent::ZoneChanged {
            object_id: ObjectId(9),
            from: None,
            to: Zone::Battlefield,
            record: Box::new(ZoneChangeRecord::test_minimal(
                ObjectId(9),
                None,
                Zone::Battlefield,
            )),
        };
        assert!(!match_changes_zone(
            &from_none,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn nontoken_artifact_etb_trigger_rejects_created_artifact_tokens() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(30),
            PlayerId(0),
            "Weapons Manufacturing".to_string(),
            Zone::Battlefield,
        );
        let trigger = parse_trigger_line(
            "Whenever one or more nontoken artifacts you control enter, create a Munitions token.",
            "Weapons Manufacturing",
        );

        let valid_card = trigger.valid_card.as_ref().expect("valid_card");
        let TargetFilter::Typed(tf) = valid_card else {
            panic!("expected typed valid_card, got {valid_card:?}");
        };
        assert!(tf.type_filters.contains(&TypeFilter::Artifact));
        assert!(tf.properties.contains(&FilterProp::NonToken));

        let nontoken_artifact = ObjectId(31);
        let nontoken_event = GameEvent::ZoneChanged {
            object_id: nontoken_artifact,
            from: Some(Zone::Hand),
            to: Zone::Battlefield,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                core_types: vec![CoreType::Artifact],
                controller: PlayerId(0),
                owner: PlayerId(0),
                arrival: crate::types::game_state::ArrivalIdentity {
                    owner: PlayerId(0),
                    controller: PlayerId(0),
                },
                is_token: false,
                ..ZoneChangeRecord::test_minimal(
                    nontoken_artifact,
                    Some(Zone::Hand),
                    Zone::Battlefield,
                )
            }),
        };
        assert!(match_changes_zone(
            &nontoken_event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        let munitions = ObjectId(32);
        let token_event = GameEvent::ZoneChanged {
            object_id: munitions,
            from: None,
            to: Zone::Battlefield,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                name: "Munitions".to_string(),
                core_types: vec![CoreType::Artifact],
                controller: PlayerId(0),
                owner: PlayerId(0),
                arrival: crate::types::game_state::ArrivalIdentity {
                    owner: PlayerId(0),
                    controller: PlayerId(0),
                },
                is_token: true,
                ..ZoneChangeRecord::test_minimal(munitions, None, Zone::Battlefield)
            }),
        };
        assert!(!match_changes_zone(
            &token_event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn searched_library_matches_you_scope() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Search Elemental".to_string(),
            Zone::Battlefield,
        );
        let trigger = parse_trigger_line(
            "Whenever you search your library, scry 1.",
            "Search Elemental",
        );
        let event = GameEvent::PlayerPerformedAction {
            player_id: PlayerId(0),
            action: PlayerActionKind::SearchedLibrary,
            look_count: None,
            scry_bottom_count: None,
            scry_top_count: None,
        };
        assert!(match_player_action(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn searched_library_rejects_controller_for_opponent_scope() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Archivist of Oghma".to_string(),
            Zone::Battlefield,
        );
        let trigger = parse_trigger_line(
            "Whenever an opponent searches their library, you gain 1 life and draw a card.",
            "Archivist of Oghma",
        );
        let event = GameEvent::PlayerPerformedAction {
            player_id: PlayerId(0),
            action: PlayerActionKind::SearchedLibrary,
            look_count: None,
            scry_bottom_count: None,
            scry_top_count: None,
        };
        assert!(!match_player_action(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn searched_library_matches_opponent_scope() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(12),
            PlayerId(0),
            "Wan Shi Tong, Librarian".to_string(),
            Zone::Battlefield,
        );
        let trigger = parse_trigger_line(
            "Whenever an opponent searches their library, put a +1/+1 counter on Wan Shi Tong and draw a card.",
            "Wan Shi Tong, Librarian",
        );
        let event = GameEvent::PlayerPerformedAction {
            player_id: PlayerId(1),
            action: PlayerActionKind::SearchedLibrary,
            look_count: None,
            scry_bottom_count: None,
            scry_top_count: None,
        };
        assert!(match_player_action(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn multi_action_trigger_matches_allowed_action() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(13),
            PlayerId(0),
            "River Song".to_string(),
            Zone::Battlefield,
        );
        let trigger = parse_trigger_line(
            "Whenever an opponent scries, surveils, or searches their library, put a +1/+1 counter on River Song. Then River Song deals damage to that player equal to its power.",
            "River Song",
        );
        let event = GameEvent::PlayerPerformedAction {
            player_id: PlayerId(1),
            action: PlayerActionKind::Surveil,
            look_count: None,
            scry_bottom_count: None,
            scry_top_count: None,
        };
        assert!(match_player_action(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn multi_action_trigger_rejects_disallowed_action() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(14),
            PlayerId(0),
            "Matoya, Archon Elder".to_string(),
            Zone::Battlefield,
        );
        let trigger = parse_trigger_line(
            "Whenever you scry or surveil, draw a card.",
            "Matoya, Archon Elder",
        );
        let event = GameEvent::PlayerPerformedAction {
            player_id: PlayerId(0),
            action: PlayerActionKind::SearchedLibrary,
            look_count: None,
            scry_bottom_count: None,
            scry_top_count: None,
        };
        assert!(!match_player_action(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn player_performed_action_matches_proliferate() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(15),
            PlayerId(0),
            "Scheming Aspirant".to_string(),
            Zone::Battlefield,
        );
        let trigger = parse_trigger_line(
            "Whenever you proliferate, each opponent loses 2 life and you gain 2 life.",
            "Scheming Aspirant",
        );
        let event = GameEvent::PlayerPerformedAction {
            player_id: PlayerId(0),
            action: PlayerActionKind::Proliferate,
            look_count: None,
            scry_bottom_count: None,
            scry_top_count: None,
        };
        assert!(match_player_action(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn changes_zone_dies_matches() {
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::ChangesZone);
        trigger.origin = Some(Zone::Battlefield);
        trigger.destination = Some(Zone::Graveyard);

        let event = zone_changed_event(
            ObjectId(5),
            Zone::Battlefield,
            Zone::Graveyard,
            Vec::new(),
            Vec::new(),
        );
        assert!(match_changes_zone(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn leaves_battlefield_without_dying_rejects_graveyard_destination() {
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::LeavesBattlefield);
        trigger.destination_constraint = DestinationConstraint::NotEquals(Zone::Graveyard);

        let to_exile = zone_changed_event(
            ObjectId(5),
            Zone::Battlefield,
            Zone::Exile,
            Vec::new(),
            Vec::new(),
        );
        assert!(match_leaves_battlefield(
            &to_exile,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));

        let to_graveyard = zone_changed_event(
            ObjectId(5),
            Zone::Battlefield,
            Zone::Graveyard,
            Vec::new(),
            Vec::new(),
        );
        assert!(!match_leaves_battlefield(
            &to_graveyard,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn changes_zone_origin_graveyard_rejects_command_zone_event() {
        // CR 603.6 + CR 603.6a — issue #396: Flayer of the Hatebound's
        // "whenever this creature or another creature enters from your
        // graveyard" trigger must NOT fire when a creature enters from any
        // other zone. Drives the same runtime entry-point the engine uses
        // (`match_changes_zone`) with a Command-zone → Battlefield event to
        // prove the parsed `origin = Some(Graveyard)` is actually honored at
        // match time (and a parser-only fix is not a no-op).
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::ChangesZone);
        trigger.origin = Some(Zone::Graveyard);
        trigger.destination = Some(Zone::Battlefield);

        // Positive case: enters from graveyard — must match.
        let graveyard_event = zone_changed_event(
            ObjectId(5),
            Zone::Graveyard,
            Zone::Battlefield,
            vec![CoreType::Creature],
            Vec::new(),
        );
        assert!(match_changes_zone(
            &graveyard_event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state,
        ));

        // Negative case (the user-reported bug): commander cast from the
        // command zone — must NOT match.
        let command_zone_event = zone_changed_event(
            ObjectId(5),
            Zone::Command,
            Zone::Battlefield,
            vec![CoreType::Creature],
            Vec::new(),
        );
        assert!(!match_changes_zone(
            &command_zone_event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state,
        ));

        // Negative case: creature cast normally from hand — must NOT match.
        let hand_event = zone_changed_event(
            ObjectId(5),
            Zone::Hand,
            Zone::Battlefield,
            vec![CoreType::Creature],
            Vec::new(),
        );
        assert!(!match_changes_zone(
            &hand_event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state,
        ));
    }

    #[test]
    fn changes_zone_attached_to_matches_via_record_snapshot() {
        // CR 603.10a + CR 603.6e + CR 702.6: Skullclamp's "whenever equipped
        // creature dies" fires off the dying creature's zone-change record.
        // The record's `attachments` snapshot captures Skullclamp before SBA
        // (CR 704.5n) clears the live `attached_to` pointer. `AttachedTo`
        // matches when the snapshot contains the trigger source.
        use crate::types::ability::AttachmentKind;
        use crate::types::game_state::AttachmentSnapshot;

        let mut state = setup();
        let skullclamp = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Skullclamp".to_string(),
            Zone::Battlefield,
        );
        let skullclamp_identity = crate::types::identifiers::ObjectIncarnationRef::from_object(
            state.objects.get(&skullclamp).expect("Skullclamp exists"),
        );
        let creature = ObjectId(99);

        let mut trigger = make_trigger(TriggerMode::ChangesZone);
        trigger.origin = Some(Zone::Battlefield);
        trigger.destination = Some(Zone::Graveyard);
        trigger.valid_card = Some(TargetFilter::AttachedTo);

        // Event: equipped creature dies; snapshot carries Skullclamp as an
        // Equipment attachment that was on the creature at the instant of
        // the zone change.
        let event = GameEvent::ZoneChanged {
            object_id: creature,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                attachments: vec![AttachmentSnapshot {
                    object_id: skullclamp,
                    identity: Some(skullclamp_identity),
                    controller: PlayerId(0),
                    kind: AttachmentKind::Equipment,
                }],
                ..ZoneChangeRecord::test_minimal(creature, Some(Zone::Battlefield), Zone::Graveyard)
            }),
        };

        assert!(match_changes_zone(
            &event,
            &trigger,
            &test_trigger_source_context(&state, skullclamp),
            &state
        ));
    }

    #[test]
    fn changes_zone_attached_to_no_match_when_not_attached() {
        // CR 603.10a: An unequipped Skullclamp observing a different creature
        // die must not trigger — the record's attachment snapshot does not
        // contain the Equipment.
        let mut state = setup();
        let skullclamp = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Skullclamp".to_string(),
            Zone::Battlefield,
        );
        let creature = ObjectId(99);

        let mut trigger = make_trigger(TriggerMode::ChangesZone);
        trigger.origin = Some(Zone::Battlefield);
        trigger.destination = Some(Zone::Graveyard);
        trigger.valid_card = Some(TargetFilter::AttachedTo);

        // No attachments on the dying creature — attachments snapshot empty.
        let event = GameEvent::ZoneChanged {
            object_id: creature,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(ZoneChangeRecord::test_minimal(
                creature,
                Some(Zone::Battlefield),
                Zone::Graveyard,
            )),
        };

        assert!(!match_changes_zone(
            &event,
            &trigger,
            &test_trigger_source_context(&state, skullclamp),
            &state
        ));
    }

    #[test]
    fn changes_zone_attached_to_matches_aura_look_back() {
        // CR 603.6e + CR 603.10a: "Whenever enchanted creature dies" — the
        // Aura's trigger source resolves identically to Equipment, via the
        // attachments snapshot.
        use crate::types::ability::AttachmentKind;
        use crate::types::game_state::AttachmentSnapshot;

        let mut state = setup();
        let aura = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Test Aura".to_string(),
            Zone::Battlefield,
        );
        let aura_identity = crate::types::identifiers::ObjectIncarnationRef::from_object(
            state.objects.get(&aura).expect("Aura exists"),
        );
        let creature = ObjectId(42);

        let mut trigger = make_trigger(TriggerMode::ChangesZone);
        trigger.origin = Some(Zone::Battlefield);
        trigger.destination = Some(Zone::Graveyard);
        trigger.valid_card = Some(TargetFilter::AttachedTo);

        let event = GameEvent::ZoneChanged {
            object_id: creature,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                attachments: vec![AttachmentSnapshot {
                    object_id: aura,
                    identity: Some(aura_identity),
                    controller: PlayerId(0),
                    kind: AttachmentKind::Aura,
                }],
                ..ZoneChangeRecord::test_minimal(creature, Some(Zone::Battlefield), Zone::Graveyard)
            }),
        };

        assert!(match_changes_zone(
            &event,
            &trigger,
            &test_trigger_source_context(&state, aura),
            &state
        ));
    }

    #[test]
    fn changes_zone_wrong_destination_no_match() {
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::ChangesZone);
        trigger.destination = Some(Zone::Battlefield);

        let event = zone_changed_event(
            ObjectId(5),
            Zone::Hand,
            Zone::Graveyard,
            Vec::new(),
            Vec::new(),
        );
        assert!(!match_changes_zone(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn changes_zone_origin_zones_matches_each_listed_source() {
        // CR 603.10a: Laelia-style — source can be library OR graveyard. Every zone in
        // `origin_zones` must match; `match_changes_zone` treats the list as a
        // set-membership constraint (`OriginConstraint::OneOf`).
        for origin in [Zone::Library, Zone::Graveyard] {
            let state = setup();
            let mut trigger = make_trigger(TriggerMode::ChangesZoneAll);
            trigger.origin_zones = vec![Zone::Library, Zone::Graveyard];
            trigger.destination = Some(Zone::Exile);

            let event =
                zone_changed_event(ObjectId(5), origin, Zone::Exile, Vec::new(), Vec::new());
            assert!(
                match_changes_zone(
                    &event,
                    &trigger,
                    &test_trigger_source_context(&state, ObjectId(1)),
                    &state
                ),
                "listed origin {origin:?} → Exile must match"
            );
        }
    }

    #[test]
    fn changes_zone_origin_zones_rejects_unlisted_source() {
        // Hand → Exile should NOT fire a "put into exile from library/graveyard" trigger.
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::ChangesZoneAll);
        trigger.origin_zones = vec![Zone::Library, Zone::Graveyard];
        trigger.destination = Some(Zone::Exile);

        let event =
            zone_changed_event(ObjectId(5), Zone::Hand, Zone::Exile, Vec::new(), Vec::new());
        assert!(!match_changes_zone(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn changes_zone_origin_zones_takes_precedence_over_origin() {
        // When origin_zones is non-empty, the single-zone `origin` field is ignored.
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::ChangesZoneAll);
        trigger.origin = Some(Zone::Battlefield); // would otherwise block this
        trigger.origin_zones = vec![Zone::Library, Zone::Graveyard];
        trigger.destination = Some(Zone::Exile);

        let event = zone_changed_event(
            ObjectId(5),
            Zone::Library,
            Zone::Exile,
            Vec::new(),
            Vec::new(),
        );
        assert!(match_changes_zone(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn changes_zone_parsed_teval_trigger_scopes_to_own_graveyard() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(893),
            PlayerId(0),
            "Teval, the Balanced Scale".to_string(),
            Zone::Battlefield,
        );
        let trigger = parse_trigger_line(
            "Whenever one or more cards leave your graveyard, create a 2/2 black Zombie Druid creature token.",
            "Teval, the Balanced Scale",
        );

        let own_card = ObjectId(100);
        let own_card_leaves_graveyard = GameEvent::ZoneChanged {
            object_id: own_card,
            from: Some(Zone::Graveyard),
            to: Zone::Battlefield,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                controller: PlayerId(0),
                owner: PlayerId(0),
                arrival: crate::types::game_state::ArrivalIdentity {
                    owner: PlayerId(0),
                    controller: PlayerId(0),
                },
                ..ZoneChangeRecord::test_minimal(own_card, Some(Zone::Graveyard), Zone::Battlefield)
            }),
        };
        assert!(match_changes_zone(
            &own_card_leaves_graveyard,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        let opponent_card = ObjectId(101);
        let opponent_card_leaves_graveyard = GameEvent::ZoneChanged {
            object_id: opponent_card,
            from: Some(Zone::Graveyard),
            to: Zone::Battlefield,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                controller: PlayerId(1),
                owner: PlayerId(1),
                arrival: crate::types::game_state::ArrivalIdentity {
                    owner: PlayerId(1),
                    controller: PlayerId(1),
                },
                ..ZoneChangeRecord::test_minimal(
                    opponent_card,
                    Some(Zone::Graveyard),
                    Zone::Battlefield,
                )
            }),
        };
        assert!(
            !match_changes_zone(
                &opponent_card_leaves_graveyard,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "Teval must not trigger for a card leaving an opponent's graveyard"
        );

        let opponent_creature = ObjectId(102);
        let opponent_creature_dies = GameEvent::ZoneChanged {
            object_id: opponent_creature,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                core_types: vec![CoreType::Creature],
                controller: PlayerId(1),
                owner: PlayerId(1),
                arrival: crate::types::game_state::ArrivalIdentity {
                    owner: PlayerId(1),
                    controller: PlayerId(1),
                },
                ..ZoneChangeRecord::test_minimal(
                    opponent_creature,
                    Some(Zone::Battlefield),
                    Zone::Graveyard,
                )
            }),
        };
        assert!(
            !match_changes_zone(
                &opponent_creature_dies,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "Teval must not trigger for an opponent's creature dying"
        );
    }

    #[test]
    fn changes_zone_uses_event_snapshot_for_subtype_filters() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(15),
            PlayerId(0),
            "Ygra".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::ChangesZone);
        trigger.origin = Some(Zone::Battlefield);
        trigger.destination = Some(Zone::Graveyard);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::default().with_type(TypeFilter::Subtype("Food".to_string())),
        ));

        let event = zone_changed_event(
            ObjectId(77),
            Zone::Battlefield,
            Zone::Graveyard,
            vec![CoreType::Creature, CoreType::Artifact],
            vec!["Food"],
        );
        assert!(match_changes_zone(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn changes_zone_uses_event_snapshot_for_power_filter() {
        // CR 603.10: "Whenever a creature with power 4 or greater dies" must read
        // event-time power from the zone-change snapshot, not from the post-move
        // object (which has left the battlefield and no longer has a power).
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(30),
            PlayerId(0),
            "Big Death Trigger".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::ChangesZone);
        trigger.origin = Some(Zone::Battlefield);
        trigger.destination = Some(Zone::Graveyard);
        trigger.valid_card = Some(TargetFilter::Typed(TypedFilter::creature().properties(
            vec![crate::types::ability::FilterProp::PtComparison {
                stat: crate::types::ability::PtStat::Power,
                scope: crate::types::ability::PtValueScope::Current,
                comparator: crate::types::ability::Comparator::GE,
                value: crate::types::ability::QuantityExpr::Fixed { value: 4 },
            }],
        )));

        let base_event = zone_changed_event(
            ObjectId(500),
            Zone::Battlefield,
            Zone::Graveyard,
            vec![CoreType::Creature],
            Vec::new(),
        );
        // A 5/5 dying should fire the trigger.
        let event_5 = match base_event {
            GameEvent::ZoneChanged {
                object_id,
                from,
                to,
                record,
            } => GameEvent::ZoneChanged {
                object_id,
                from,
                to,
                record: Box::new(ZoneChangeRecord {
                    departed_face_down: None,
                    power: (Some(5)).into(),
                    toughness: (Some(5)).into(),
                    ..*record
                }),
            },
            _ => unreachable!(),
        };
        assert!(match_changes_zone(
            &event_5,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        // A 2/2 dying should not fire.
        let event_2 = GameEvent::ZoneChanged {
            object_id: ObjectId(501),
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                core_types: vec![CoreType::Creature],
                power: (Some(2)).into(),
                toughness: (Some(2)).into(),
                ..ZoneChangeRecord::test_minimal(
                    ObjectId(501),
                    Some(Zone::Battlefield),
                    Zone::Graveyard,
                )
            }),
        };
        assert!(!match_changes_zone(
            &event_2,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn damage_done_matches() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::DamageDone);

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(1),
            target: crate::types::ability::TargetRef::Player(PlayerId(0)),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(match_damage_done(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    /// CR 509.1g + CR 120.3: a parsed blocking-creature recipient is enforced
    /// by the production damage matcher. This must reject player damage while
    /// continuing to accept damage dealt to a creature currently blocking.
    #[test]
    fn parsed_blocking_creature_recipient_gates_damage_matcher() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Damage Source".to_string(),
            Zone::Battlefield,
        );
        let blocker = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Blocking Creature".to_string(),
            Zone::Battlefield,
        );
        let attacker = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        let nonblocking_creature = create_object(
            &mut state,
            CardId(4),
            PlayerId(1),
            "Nonblocking Creature".to_string(),
            Zone::Battlefield,
        );
        for id in [source, blocker, attacker, nonblocking_creature] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }
        state.combat = Some(crate::game::combat::CombatState {
            blocker_to_attacker: HashMap::from([(blocker, vec![attacker])]),
            ..Default::default()
        });

        let trigger = parse_trigger_line(
            "Whenever a creature deals damage to a blocking creature, draw a card.",
            "Blocking Recipient Test",
        );
        let context = test_trigger_source_context(&state, source);
        let player_damage = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Player(PlayerId(1)),
            amount: 1,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        let blocker_damage = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Object(blocker),
            amount: 1,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        let nonblocking_creature_damage = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Object(nonblocking_creature),
            amount: 1,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };

        assert!(
            !match_damage_done(&player_damage, &trigger, &context, &state),
            "a blocking-creature recipient must reject player damage"
        );
        assert!(
            match_damage_done(&blocker_damage, &trigger, &context, &state),
            "a blocking creature must satisfy the parsed recipient filter"
        );
        assert!(
            !match_damage_done(&nonblocking_creature_damage, &trigger, &context, &state),
            "a nonblocking creature must not satisfy the parsed recipient filter"
        );
    }

    #[test]
    fn damage_done_once_by_controller_matches_aggregated_combat_damage_event() {
        let mut state = setup();
        let trigger_source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Professional Face-Breaker".to_string(),
            Zone::Battlefield,
        );
        let source_a = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Attacker A".to_string(),
            Zone::Battlefield,
        );
        let source_b = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Attacker B".to_string(),
            Zone::Battlefield,
        );
        for source in [source_a, source_b] {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
        }

        let mut trigger = make_trigger(TriggerMode::DamageDoneOnceByController);
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(crate::types::ability::ControllerRef::You),
        ));
        trigger.valid_target = Some(TargetFilter::Player);

        let event = GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(source_a, 2), (source_b, 3)],
            total_damage: 5,
            source_incarnations: vec![],
        };
        assert!(match_damage_done_once_by_controller(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_source),
            &state
        ));
    }

    #[test]
    fn damage_done_once_by_controller_matches_noncombat_player_damage() {
        let mut state = setup();
        let trigger_source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Malcolm, Keen-Eyed Navigator".to_string(),
            Zone::Battlefield,
        );
        let pirate = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Pirate Pinger".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&pirate).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.subtypes.push("Pirate".to_string());
        }

        let mut trigger = make_trigger(TriggerMode::DamageDoneOnceByController);
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::You)
                .subtype("Pirate".to_string()),
        ));
        trigger.valid_target = Some(TargetFilter::Typed(TypedFilter {
            type_filters: vec![],
            controller: Some(ControllerRef::Opponent),
            properties: vec![],
        }));
        trigger.damage_kind = DamageKindFilter::Any;

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: pirate,
            target: TargetRef::Player(PlayerId(1)),
            amount: 1,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        let trigger_source_context = test_trigger_source_context(&state, trigger_source);

        assert!(match_damage_done_once_by_controller(
            &event,
            &trigger,
            &trigger_source_context,
            &state,
        ));
        assert!(matches!(
            matching_damage_done_once_by_controller_event(
                &event,
                &trigger,
                &trigger_source_context,
                &state,
            ),
            Some(GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Player(PlayerId(1)),
                amount: 1,
                is_combat: false,
                ..
            }) if source_id == pirate
        ));
    }

    #[test]
    fn damage_done_once_by_controller_combat_only_rejects_noncombat_damage() {
        let mut state = setup();
        let trigger_source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Combat Damage Watcher".to_string(),
            Zone::Battlefield,
        );
        let source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Pinger".to_string(),
            Zone::Battlefield,
        );

        let mut trigger = make_trigger(TriggerMode::DamageDoneOnceByController);
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        trigger.valid_target = Some(TargetFilter::Player);
        trigger.damage_kind = DamageKindFilter::CombatOnly;

        state
            .objects
            .get_mut(&source)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Player(PlayerId(1)),
            amount: 1,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        let trigger_source_context = test_trigger_source_context(&state, trigger_source);

        assert!(!match_damage_done_once_by_controller(
            &event,
            &trigger,
            &trigger_source_context,
            &state,
        ));
        assert!(matching_damage_done_once_by_controller_event(
            &event,
            &trigger,
            &trigger_source_context,
            &state,
        )
        .is_none());
    }

    #[test]
    fn damage_done_once_by_controller_ignores_per_source_combat_player_damage() {
        let mut state = setup();
        let trigger_source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Combat Damage Watcher".to_string(),
            Zone::Battlefield,
        );
        let source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut trigger = make_trigger(TriggerMode::DamageDoneOnceByController);
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        trigger.valid_target = Some(TargetFilter::Player);
        trigger.damage_kind = DamageKindFilter::Any;

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Player(PlayerId(1)),
            amount: 1,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        let trigger_source_context = test_trigger_source_context(&state, trigger_source);

        assert!(!match_damage_done_once_by_controller(
            &event,
            &trigger,
            &trigger_source_context,
            &state,
        ));
        assert!(matching_damage_done_once_by_controller_event(
            &event,
            &trigger,
            &trigger_source_context,
            &state,
        )
        .is_none());
    }

    #[test]
    fn matching_damage_done_once_event_respects_valid_target() {
        let mut state = setup();
        let trigger_source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Combat Damage Watcher".to_string(),
            Zone::Battlefield,
        );
        let source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut trigger = make_trigger(TriggerMode::DamageDoneOnceByController);
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        trigger.valid_target = Some(TargetFilter::Controller);

        let event = GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(source, 3)],
            total_damage: 3,
            source_incarnations: vec![],
        };

        assert!(matching_damage_done_once_by_controller_event(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_source),
            &state,
        )
        .is_none());
    }

    #[test]
    fn matching_damage_done_once_by_controller_event_computes_filtered_total() {
        // CR 120.1 + CR 510.2 + CR 608.2c: when only a subset of the
        // combat-damage sources satisfy the trigger's source filter, the rebuilt
        // event's total_damage must reflect ONLY the matching sources' damage —
        // not the aggregate. The per-source amounts come directly from the
        // event's `source_amounts` field (step-local), so double-strike /
        // extra-combat records in `damage_dealt_this_turn` do NOT inflate this.
        let mut state = setup();
        let trigger_source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Combat Damage Watcher".to_string(),
            Zone::Battlefield,
        );

        // creature_a: a Fractal creature controlled by player 0 — matches the filter.
        let creature_a = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Fractal".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&creature_a).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.subtypes.push("Fractal".to_string());
        }

        // creature_b: a plain creature controlled by player 0 — fails the subtype filter.
        let creature_b = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&creature_b).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
        }

        // The event carries step-local per-source amounts. No damage_dealt_this_turn
        // setup needed — the function reads directly from source_amounts.
        let event = GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(creature_a, 3), (creature_b, 2)],
            total_damage: 5,
            source_incarnations: vec![],
        };

        // Trigger matches only Fractal creatures (i.e., creature_a) controlled by you.
        let mut trigger = make_trigger(TriggerMode::DamageDoneOnceByController);
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::You)
                .subtype("Fractal".to_string()),
        ));

        let rebuilt = matching_damage_done_once_by_controller_event(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_source),
            &state,
        )
        .expect("a matching source should fire the trigger");
        let GameEvent::CombatDamageDealtToPlayer {
            source_amounts: rebuilt_amounts,
            total_damage,
            ..
        } = rebuilt
        else {
            panic!("expected CombatDamageDealtToPlayer, got {rebuilt:?}");
        };
        assert_eq!(rebuilt_amounts, vec![(creature_a, 3)]);
        // Only creature_a's 3 damage counts, not the aggregate 5.
        assert_eq!(total_damage, 3);
    }

    #[test]
    fn matching_damage_done_events_expands_equipped_creature_combat_damage() {
        let mut state = setup();
        let equipment = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "The Key to the Vault".to_string(),
            Zone::Battlefield,
        );
        let bearer = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Equipped Attacker".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&bearer).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
        }
        state.objects.get_mut(&equipment).unwrap().attached_to = Some(AttachTarget::Object(bearer));

        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.valid_source = Some(TargetFilter::AttachedTo);
        trigger.valid_target = Some(TargetFilter::Player);
        trigger.damage_kind = DamageKindFilter::CombatOnly;

        let event = GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(bearer, 3)],
            total_damage: 3,
            source_incarnations: vec![],
        };

        assert!(match_damage_done(
            &event,
            &trigger,
            &test_trigger_source_context(&state, equipment),
            &state
        ));
        let expanded = matching_damage_done_events(
            &event,
            &trigger,
            &test_trigger_source_context(&state, equipment),
            &state,
        );
        assert_eq!(expanded.len(), 1);
        assert!(matches!(
            expanded[0],
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Player(PlayerId(1)),
                amount: 3,
                is_combat: true,
                ..
            } if source_id == bearer
        ));
    }

    #[test]
    fn matching_damage_done_events_expands_source_filtered_combat_damage() {
        let mut state = setup();
        let watcher = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Damage Watcher".to_string(),
            Zone::Battlefield,
        );
        let attacker_a = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Attacker A".to_string(),
            Zone::Battlefield,
        );
        let attacker_b = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Attacker B".to_string(),
            Zone::Battlefield,
        );
        for attacker in [attacker_a, attacker_b] {
            state
                .objects
                .get_mut(&attacker)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        trigger.valid_target = Some(TargetFilter::Player);
        trigger.damage_kind = DamageKindFilter::CombatOnly;

        let event = GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(attacker_a, 2), (attacker_b, 3)],
            total_damage: 5,
            source_incarnations: vec![],
        };

        let per_source_event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: attacker_a,
            target: TargetRef::Player(PlayerId(1)),
            amount: 2,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            !match_damage_done(
                &per_source_event,
                &trigger,
                &test_trigger_source_context(&state, watcher),
                &state
            ),
            "source-filtered observers use the aggregate event for combat damage to players"
        );
        assert!(match_damage_done(
            &event,
            &trigger,
            &test_trigger_source_context(&state, watcher),
            &state
        ));
        assert_eq!(
            matching_damage_done_events(
                &event,
                &trigger,
                &test_trigger_source_context(&state, watcher),
                &state
            )
            .len(),
            2
        );
    }

    #[test]
    fn plural_player_combat_damage_aggregate_keeps_savanti_on_the_raw_route() {
        use crate::types::card_type::CoreType;

        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Combat watcher".into(),
            Zone::Battlefield,
        );
        let ninja = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Attacking Ninja".into(),
            Zone::Battlefield,
        );
        let object = state.objects.get_mut(&ninja).unwrap();
        object.card_types.core_types.push(CoreType::Creature);
        object.card_types.subtypes.push("Ninja".into());
        let pin = ObjectIncarnationRef::of(ninja, object.incarnation);
        let aggregate = GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(ninja, 3)],
            total_damage: 3,
            source_incarnations: vec![pin],
        };
        let context = test_trigger_source_context(&state, source);
        let mut trigger = make_trigger(TriggerMode::DamageDoneOnce);
        trigger.batched = true;
        trigger.damage_kind = DamageKindFilter::CombatOnly;
        trigger.valid_target = Some(TargetFilter::Player);
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        assert!(match_damage_done(&aggregate, &trigger, &context, &state));

        // Savanti's injected Ninja/Opponent shape matches the individual leg.
        trigger.valid_target = Some(TargetFilter::Opponent);
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::You)
                .subtype("Ninja".into()),
        ));
        assert!(!match_damage_done(&aggregate, &trigger, &context, &state));
        let raw = matching_damage_done_events(
            &aggregate,
            &TriggerDefinition::new(TriggerMode::DamageDone).valid_source(TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::You),
            )),
            &context,
            &state,
        );
        let [leg] = raw.as_slice() else {
            panic!("expected one raw Ninja combat leg");
        };
        assert!(match_damage_done(leg, &trigger, &context, &state));
    }

    #[test]
    fn matching_damage_done_events_does_not_expand_once_modes() {
        let mut state = setup();
        let watcher = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Damage Watcher".to_string(),
            Zone::Battlefield,
        );
        let attacker_a = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Attacker A".to_string(),
            Zone::Battlefield,
        );
        let attacker_b = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Attacker B".to_string(),
            Zone::Battlefield,
        );
        for attacker in [attacker_a, attacker_b] {
            state
                .objects
                .get_mut(&attacker)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        let mut trigger = make_trigger(TriggerMode::DamageDoneOnce);
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        trigger.valid_target = Some(TargetFilter::Player);
        trigger.damage_kind = DamageKindFilter::CombatOnly;

        let event = GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(attacker_a, 2), (attacker_b, 3)],
            total_damage: 5,
            source_incarnations: vec![],
        };

        assert!(!match_damage_done(
            &event,
            &trigger,
            &test_trigger_source_context(&state, watcher),
            &state
        ));
        assert!(matching_damage_done_events(
            &event,
            &trigger,
            &test_trigger_source_context(&state, watcher),
            &state
        )
        .is_empty());
    }

    #[test]
    fn matching_damage_done_events_does_not_expand_self_source_triggers() {
        let mut state = setup();
        let attacker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Tempest Hawk".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.valid_source = Some(TargetFilter::SelfRef);
        trigger.valid_target = Some(TargetFilter::Player);
        trigger.damage_kind = DamageKindFilter::CombatOnly;

        let event = GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(attacker, 2)],
            total_damage: 2,
            source_incarnations: vec![],
        };

        assert!(
            !match_damage_done(
                &event,
                &trigger,
                &test_trigger_source_context(&state, attacker),
                &state
            ),
            "SelfRef triggers must not match aggregate combat damage"
        );
        assert!(!listens_on_aggregate_combat_damage_done(&trigger));
        assert!(matching_damage_done_events(
            &event,
            &trigger,
            &test_trigger_source_context(&state, attacker),
            &state
        )
        .is_empty());
    }

    /// CR 120.3: a SelfRef object-recipient trigger ("deals damage to a
    /// creature") fires on damage to a matching object but NOT on damage to a
    /// player. Exercises the per-event `match_damage_done` path (Step 0a guard)
    /// for the 37 SelfRef cards in the class (Strax, Lowland Basilisk, Mirri).
    #[test]
    fn object_recipient_self_ref_gates_player_vs_object() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Strax, Sontaran Nurse".to_string(),
            Zone::Battlefield,
        );
        let damaged_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Damaged Creature".to_string(),
            Zone::Battlefield,
        );
        let noncreature = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Damaged Artifact".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&damaged_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.valid_source = Some(TargetFilter::SelfRef);
        trigger.valid_target = Some(TargetFilter::Typed(TypedFilter::creature()));

        // Damage to a creature recipient fires.
        let to_creature = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Object(damaged_creature),
            amount: 2,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(match_damage_done(
            &to_creature,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        // Damage to a player must NOT fire (Step 0a: type-bearing filter rejects
        // a player recipient).
        let to_player = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Player(PlayerId(1)),
            amount: 2,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(!match_damage_done(
            &to_player,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        // Damage to a non-creature object must NOT fire (Object arm type gate).
        let to_noncreature = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Object(noncreature),
            amount: 2,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(!match_damage_done(
            &to_noncreature,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    /// CR 120.3: a planeswalker-recipient trigger gates on the damaged object's
    /// type the same way and still rejects player recipients.
    #[test]
    fn object_recipient_planeswalker_gates_player_vs_object() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Questing Beast".to_string(),
            Zone::Battlefield,
        );
        let planeswalker = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Damaged Planeswalker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&planeswalker)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Planeswalker);

        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.valid_source = Some(TargetFilter::SelfRef);
        trigger.valid_target = Some(TargetFilter::Typed(TypedFilter::new(
            TypeFilter::Planeswalker,
        )));

        let to_pw = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Object(planeswalker),
            amount: 2,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(match_damage_done(
            &to_pw,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        let to_player = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Player(PlayerId(1)),
            amount: 2,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(!match_damage_done(
            &to_player,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    /// CR 120.3 + CR 102.2: A "deals damage to a player or battle" trigger uses
    /// `TargetFilter::Or { filters: [Player, Typed(Battle)] }` as emitted by
    /// `parse_damage_to_qualifier`. The `TargetRef::Object` arm of
    /// `match_damage_done` must NOT treat the disjunction as a player-scope filter
    /// (it's an `Or`, not a controller-only `Typed`), and must delegate to
    /// `target_filter_matches_object` so the `Typed(Battle)` leg resolves.
    ///
    /// Regression: fires for a battle object recipient, does NOT fire for a
    /// non-battle object recipient, and still fires for a player recipient.
    #[test]
    fn battle_object_recipient_fires_for_player_or_battle_trigger() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Trigger Source".to_string(),
            Zone::Battlefield,
        );
        let battle = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Invaded Farmland".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&battle)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Battle);
        let creature = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Noncombatant Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Exact shape `parse_damage_to_qualifier` emits for "a player or battle".
        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.valid_target = Some(TargetFilter::Or {
            filters: vec![
                TargetFilter::Player,
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Battle)),
            ],
        });

        // Damage to a battle object fires (TargetRef::Object arm, Or's Battle leg).
        let to_battle = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Object(battle),
            amount: 2,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            match_damage_done(
                &to_battle,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "battle object recipient must fire a 'player or battle' trigger"
        );

        // Damage to a non-battle object must NOT fire (creature matches neither leg).
        let to_creature = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Object(creature),
            amount: 2,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            !match_damage_done(
                &to_creature,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "non-battle object recipient must not fire a 'player or battle' trigger"
        );

        // Damage to a player still fires via the Or's Player leg.
        let to_player = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Player(PlayerId(1)),
            amount: 2,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            match_damage_done(
                &to_player,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "player recipient must fire a 'player or battle' trigger via its Player leg"
        );
    }

    /// CR 120.3 + CR 102.2: Step 0a must NOT over-reject the legitimate
    /// player-scope recipient case ("to an opponent" → controller-only Typed).
    /// Player recipient still fires; an object an opponent controls does not
    /// (preserves the established Coastal Piracy behavior).
    #[test]
    fn player_scope_recipient_still_fires_on_player_after_guard() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Coastal Piracy".to_string(),
            Zone::Battlefield,
        );
        let opp_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&opp_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.valid_source = Some(TargetFilter::SelfRef);
        // "to an opponent" → controller-only Typed (player-scope).
        trigger.valid_target = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::Opponent),
        ));

        let to_opp = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Player(PlayerId(1)),
            amount: 1,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(match_damage_done(
            &to_opp,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        let to_opp_creature = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Object(opp_creature),
            amount: 1,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(!match_damage_done(
            &to_opp_creature,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    /// CR 120.3 + CR 102.2: a mixed "a player or planeswalker" recipient
    /// (`Or { Player, Typed([Planeswalker]) }`, Hunter's Insight) must STILL fire
    /// on combat damage to a player — the player-arm guard
    /// (`damage_recipient_filter_can_match_player`) admits the disjunction through
    /// its `Player` leg — while a creature object (not in the disjunction) does
    /// not fire.
    #[test]
    fn mixed_player_or_planeswalker_recipient_fires_on_player() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Hunter's Insight Bear".to_string(),
            Zone::Battlefield,
        );
        let creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Some Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.valid_source = Some(TargetFilter::SelfRef);
        trigger.valid_target = Some(TargetFilter::Or {
            filters: vec![
                TargetFilter::Player,
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Planeswalker)),
            ],
        });
        trigger.damage_kind = DamageKindFilter::CombatOnly;

        // Combat damage to a player fires (Player leg of the disjunction).
        let to_player = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Player(PlayerId(1)),
            amount: 3,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(match_damage_done(
            &to_player,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        // Combat damage to a creature (not a planeswalker) does not fire.
        let to_creature = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Object(creature),
            amount: 3,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(!match_damage_done(
            &to_creature,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    /// CR 120.3: a NON-SelfRef object-recipient trigger (aggregate listener,
    /// Greven il-Vec / Giant's Skewer shape) must NOT fire on combat damage to a
    /// player via the aggregate path. This is the Step 0b regression guard — the
    /// exact mis-fire the new blocker describes. Without Step 0b
    /// `match_damage_done` returns true here.
    #[test]
    fn object_recipient_aggregate_rejects_player_combat_damage() {
        let mut state = setup();
        let watcher = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Greven il-Vec".to_string(),
            Zone::Battlefield,
        );
        let attacker = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Creature You Control".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut trigger = make_trigger(TriggerMode::DamageDone);
        // Non-SelfRef source → aggregate listener.
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        // Object-recipient valid_target ("to a creature").
        trigger.valid_target = Some(TargetFilter::Typed(TypedFilter::creature()));
        trigger.damage_kind = DamageKindFilter::CombatOnly;

        let event = GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(attacker, 3)],
            total_damage: 3,
            source_incarnations: vec![],
        };

        assert!(listens_on_aggregate_combat_damage_done(&trigger));
        // Step 0b: the type-bearing valid_target rejects the player recipient.
        assert!(!match_damage_done(
            &event,
            &trigger,
            &test_trigger_source_context(&state, watcher),
            &state
        ));
        assert!(matching_combat_damage_to_player_sources(
            &trigger,
            &test_trigger_source_context(&state, watcher),
            &state,
            PlayerId(1),
            &[(attacker, 3)],
            &[]
        )
        .is_empty());

        // A player-scope valid_target ("to you") must still pass the guard and
        // return the matching sources — Step 0b must not over-reject. "to you"
        // resolves to the trigger source's controller (PlayerId(0)), so the
        // damaged player must be PlayerId(0) for the recipient to match.
        trigger.valid_target = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::You),
        ));
        assert_eq!(
            matching_combat_damage_to_player_sources(
                &trigger,
                &test_trigger_source_context(&state, watcher),
                &state,
                PlayerId(0),
                &[(attacker, 3)],
                &[]
            ),
            vec![(attacker, 3)]
        );
    }

    /// CR 120.1 + CR 108.3: The Beast smoke — a non-SelfRef aggregate listener
    /// with `valid_target = None` and the relational condition is unaffected by
    /// Step 0b (the `Some(vt)` guard is skipped) and still expands per-source
    /// synthetic events.
    #[test]
    fn owner_relation_trigger_expands_aggregate_unaffected_by_guard() {
        let mut state = setup();
        let beast = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "The Beast, Deathless Prince".to_string(),
            Zone::Battlefield,
        );
        let attacker = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Some Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.valid_source = Some(TargetFilter::Typed(TypedFilter::creature()));
        trigger.valid_target = None;
        trigger.condition = Some(TriggerCondition::DamagedPlayerIsEventSourceOwner);
        trigger.damage_kind = DamageKindFilter::CombatOnly;

        let event = GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(attacker, 4)],
            total_damage: 4,
            source_incarnations: vec![],
        };

        assert!(listens_on_aggregate_combat_damage_done(&trigger));
        // No valid_target → Step 0b's Some(vt) block is skipped; matcher fires
        // (the owner relation is gated separately by the condition evaluator).
        assert!(match_damage_done(
            &event,
            &trigger,
            &test_trigger_source_context(&state, beast),
            &state
        ));
        assert_eq!(
            matching_damage_done_events(
                &event,
                &trigger,
                &test_trigger_source_context(&state, beast),
                &state
            )
            .len(),
            1
        );
    }

    #[test]
    fn spell_cast_matches() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::SpellCast);

        let event = GameEvent::SpellCast {
            card_id: CardId(10),
            controller: PlayerId(0),
            object_id: ObjectId(10),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        };
        assert!(match_spell_cast(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    /// Push a spell stack entry whose `ResolvedAbility.context.cast_from_zone`
    /// is set to `origin` — mirrors the production path in
    /// `casting_costs.rs:2540` where the cast-origin zone is stamped on the
    /// ability context before `GameEvent::SpellCast` is emitted.
    fn push_spell_with_cast_origin(
        state: &mut GameState,
        object_id: ObjectId,
        controller: PlayerId,
        origin: Zone,
    ) {
        let mut ability = ResolvedAbility::new(
            crate::types::ability::Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: crate::types::ability::TargetFilter::Controller,
            },
            vec![],
            object_id,
            controller,
        );
        ability.context.cast_from_zone = Some(origin);
        state.stack.push_back(StackEntry {
            id: object_id,
            source_id: object_id,
            controller,
            kind: StackEntryKind::Spell {
                card_id: CardId(100),
                ability: Some(Box::new(ability)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
    }

    /// CR 601.2a + #538 — Ghostly Pilferer shape. Trigger has
    /// `spell_cast_origin = NotEquals(Hand)`; an opponent casting an instant
    /// from hand must NOT fire it. Discriminating: the pre-fix matcher (no
    /// cast-origin gate) returned `true` for this event.
    #[test]
    fn spell_cast_not_equals_hand_rejects_hand_cast() {
        let mut state = setup();
        let trigger_controller = PlayerId(0);
        let opponent = PlayerId(1);
        // Trigger source must be a real object so `valid_target` resolution
        // can read its controller (CR 109.5).
        let source = create_object(
            &mut state,
            CardId(1),
            trigger_controller,
            "Ghostly Pilferer".to_string(),
            Zone::Battlefield,
        );
        let spell_id = ObjectId(70);
        push_spell_with_cast_origin(&mut state, spell_id, opponent, Zone::Hand);

        let mut trigger = make_trigger(TriggerMode::SpellCast);
        trigger.valid_target = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::Opponent),
        ));
        trigger.spell_cast_origin = OriginConstraint::NotEquals(Zone::Hand);

        let event = GameEvent::SpellCast {
            card_id: CardId(100),
            controller: opponent,
            object_id: spell_id,
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        };
        assert!(!match_spell_cast(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    /// CR 601.2a + #538 — same trigger shape, but the opponent casts from
    /// exile (flashback). Trigger MUST fire. Companion discriminator to the
    /// negative test above — together they prove the gate distinguishes
    /// origins rather than uniformly accepting or rejecting.
    #[test]
    fn spell_cast_not_equals_hand_accepts_exile_cast() {
        let mut state = setup();
        let trigger_controller = PlayerId(0);
        let opponent = PlayerId(1);
        let source = create_object(
            &mut state,
            CardId(1),
            trigger_controller,
            "Ghostly Pilferer".to_string(),
            Zone::Battlefield,
        );
        let spell_id = ObjectId(71);
        push_spell_with_cast_origin(&mut state, spell_id, opponent, Zone::Exile);

        let mut trigger = make_trigger(TriggerMode::SpellCast);
        trigger.valid_target = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::Opponent),
        ));
        trigger.spell_cast_origin = OriginConstraint::NotEquals(Zone::Hand);

        let event = GameEvent::SpellCast {
            card_id: CardId(100),
            controller: opponent,
            object_id: spell_id,
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        };
        assert!(match_spell_cast(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    /// CR 601.2a — positive-direction shape (Snapcaster-class "whenever you
    /// cast a spell from your graveyard"). `Equals(Graveyard)` fires on
    /// graveyard cast, rejects hand cast.
    #[test]
    fn spell_cast_equals_graveyard_discriminates() {
        let mut state = setup();
        let caster = PlayerId(0);
        let source = create_object(
            &mut state,
            CardId(1),
            caster,
            "Source".to_string(),
            Zone::Battlefield,
        );

        // Graveyard cast → fires.
        let gy_id = ObjectId(80);
        push_spell_with_cast_origin(&mut state, gy_id, caster, Zone::Graveyard);
        let mut trigger = make_trigger(TriggerMode::SpellCast);
        trigger.valid_target = Some(TargetFilter::Controller);
        trigger.spell_cast_origin = OriginConstraint::Equals(Zone::Graveyard);
        let event = GameEvent::SpellCast {
            card_id: CardId(100),
            controller: caster,
            object_id: gy_id,
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        };
        assert!(match_spell_cast(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        // Hand cast → does not fire.
        let hand_id = ObjectId(81);
        push_spell_with_cast_origin(&mut state, hand_id, caster, Zone::Hand);
        let event = GameEvent::SpellCast {
            card_id: CardId(100),
            controller: caster,
            object_id: hand_id,
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        };
        assert!(!match_spell_cast(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    /// CR 707.10 — a copy is not cast and has no cast origin. A SpellCopy /
    /// SpellCastOrCopy trigger with a non-Any cast-origin constraint must
    /// reject the SpellCopied event.
    #[test]
    fn spell_copy_rejected_when_origin_constraint_is_set() {
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::SpellCastOrCopy);
        trigger.spell_cast_origin = OriginConstraint::Equals(Zone::Graveyard);

        let event = GameEvent::SpellCopied {
            card_id: CardId(10),
            controller: PlayerId(0),
            object_id: ObjectId(10),
            original_id: ObjectId(10),
        };
        assert!(!match_spell_cast(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn unknown_trigger_mode_doesnt_crash() {
        let registry = build_trigger_registry();
        let unknown = TriggerMode::Unknown("FakeMode".to_string());
        // Unknown modes are not in the registry
        assert!(!registry.contains_key(&unknown));
    }

    #[test]
    fn registry_has_all_137_modes() {
        let registry = build_trigger_registry();
        // Count all registered modes (should be 137+)
        assert!(
            registry.len() >= 137,
            "Expected 137+ registered trigger modes, got {}",
            registry.len()
        );
    }

    #[test]
    fn life_gained_matches_positive() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::LifeGained);
        let event = GameEvent::LifeChanged {
            position: Default::default(),
            player_id: PlayerId(0),
            amount: 3,
            new_total: crate::types::events::LifeTotalReading::default(),
            damage_source: Default::default(),
        };
        assert!(match_life_gained(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));

        let loss_event = GameEvent::LifeChanged {
            position: Default::default(),
            player_id: PlayerId(0),
            amount: -3,
            new_total: crate::types::events::LifeTotalReading::default(),
            damage_source: Default::default(),
        };
        assert!(!match_life_gained(
            &loss_event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn life_lost_matches_negative() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::LifeLost);
        let event = GameEvent::LifeChanged {
            position: Default::default(),
            player_id: PlayerId(0),
            amount: -3,
            new_total: crate::types::events::LifeTotalReading::default(),
            damage_source: Default::default(),
        };
        assert!(match_life_lost(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));

        let gain_event = GameEvent::LifeChanged {
            position: Default::default(),
            player_id: PlayerId(0),
            amount: 3,
            new_total: crate::types::events::LifeTotalReading::default(),
            damage_source: Default::default(),
        };
        assert!(!match_life_lost(
            &gain_event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn life_lost_exact_amount_constraint_gates_magnitude() {
        // CR 119.3: "loses exactly 1 life" — the trigger fires only on an event
        // whose magnitude is exactly 1, not on larger losses.
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::LifeLost);
        trigger.life_amount = Some((Comparator::EQ, 1));

        let loss_one = GameEvent::LifeChanged {
            position: Default::default(),
            player_id: PlayerId(0),
            amount: -1,
            new_total: crate::types::events::LifeTotalReading::default(),
            damage_source: Default::default(),
        };
        assert!(match_life_lost(
            &loss_one,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));

        let loss_two = GameEvent::LifeChanged {
            position: Default::default(),
            player_id: PlayerId(0),
            amount: -2,
            new_total: crate::types::events::LifeTotalReading::default(),
            damage_source: Default::default(),
        };
        assert!(!match_life_lost(
            &loss_two,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn life_lost_or_more_amount_constraint_accepts_at_or_above() {
        // CR 119.3: "loses 3 or more life" — same building block, GE comparator.
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::LifeLost);
        trigger.life_amount = Some((Comparator::GE, 3));

        let loss_two = GameEvent::LifeChanged {
            position: Default::default(),
            player_id: PlayerId(0),
            amount: -2,
            new_total: crate::types::events::LifeTotalReading::default(),
            damage_source: Default::default(),
        };
        assert!(!match_life_lost(
            &loss_two,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));

        let loss_four = GameEvent::LifeChanged {
            position: Default::default(),
            player_id: PlayerId(0),
            amount: -4,
            new_total: crate::types::events::LifeTotalReading::default(),
            damage_source: Default::default(),
        };
        assert!(match_life_lost(
            &loss_four,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn attacker_blocked_matches_when_source_is_blocked() {
        let mut state = setup();
        let attacker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        let blocker = ObjectId(99);

        let event = GameEvent::BlockersDeclared {
            assignments: vec![(blocker, attacker)],
            blocker_incarnations: Vec::new(),
        };
        let trigger = make_trigger(TriggerMode::AttackerBlocked);
        assert!(match_attacker_blocked(
            &event,
            &trigger,
            &test_trigger_source_context(&state, attacker),
            &state
        ));
    }

    #[test]
    fn attacker_blocked_does_not_match_other_attacker() {
        let state = setup();
        let other = ObjectId(50);
        let blocker = ObjectId(99);

        let event = GameEvent::BlockersDeclared {
            assignments: vec![(blocker, other)],
            blocker_incarnations: Vec::new(),
        };
        let trigger = make_trigger(TriggerMode::AttackerBlocked);
        assert!(!match_attacker_blocked(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn blocks_trigger_events_split_per_blocked_attacker() {
        let mut state = setup();
        let blocker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Loyal Sentry".to_string(),
            Zone::Battlefield,
        );
        let first_attacker = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "First Attacker".to_string(),
            Zone::Battlefield,
        );
        let second_attacker = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Second Attacker".to_string(),
            Zone::Battlefield,
        );
        for attacker in [first_attacker, second_attacker] {
            state
                .objects
                .get_mut(&attacker)
                .unwrap()
                .card_types
                .core_types = vec![CoreType::Creature];
        }
        let mut trigger = make_trigger(TriggerMode::Blocks).valid_card(TargetFilter::SelfRef);
        trigger.valid_target = Some(TargetFilter::Typed(TypedFilter::creature()));
        let blocker_incarnation = state.objects[&blocker].incarnation;
        let event = GameEvent::BlockersDeclared {
            assignments: vec![(blocker, first_attacker), (blocker, second_attacker)],
            blocker_incarnations: vec![Some(blocker_incarnation), Some(blocker_incarnation)],
        };

        let matched = matching_block_events(
            &event,
            &trigger,
            &test_trigger_source_context(&state, blocker),
            &state,
        );

        assert_eq!(matched.len(), 2);
        assert_eq!(
            matched,
            vec![
                GameEvent::BlockersDeclared {
                    assignments: vec![(blocker, first_attacker)],
                    blocker_incarnations: vec![Some(blocker_incarnation)],
                },
                GameEvent::BlockersDeclared {
                    assignments: vec![(blocker, second_attacker)],
                    blocker_incarnations: vec![Some(blocker_incarnation)],
                },
            ]
        );
    }

    // CR 509.3a: each blocker triggers once, preserving its first assignment.
    #[test]
    fn bare_block_events_preserve_first_assignment_order_and_object_identity() {
        let mut state = setup();
        let ids: Vec<_> = (1..=4)
            .map(|n| {
                create_object(
                    &mut state,
                    CardId(n),
                    PlayerId(0),
                    "Same name".to_string(),
                    Zone::Battlefield,
                )
            })
            .collect();
        // Use distinct incarnation values so the test detects a firing that
        // accidentally reuses the first assignment's stamp.
        state.objects.get_mut(&ids[1]).unwrap().incarnation = 1;
        let trigger = make_trigger(TriggerMode::Blocks);
        let context = test_trigger_source_context(&state, ids[0]);
        let mut all_blockers = trigger.clone();
        all_blockers.valid_card = Some(TargetFilter::Any);
        let assignments = vec![
            (ids[0], ids[2]),
            (ids[1], ids[3]),
            (ids[0], ids[3]),
            (ids[1], ids[2]),
        ];
        for ordered in [assignments.clone(), assignments.into_iter().rev().collect()] {
            let blocker_incarnations: Vec<Option<u64>> = ordered
                .iter()
                .map(|(blocker, _)| Some(state.objects[blocker].incarnation))
                .collect();
            let expected = vec![
                GameEvent::BlockersDeclared {
                    assignments: vec![ordered[0]],
                    blocker_incarnations: vec![blocker_incarnations[0]],
                },
                GameEvent::BlockersDeclared {
                    assignments: vec![ordered[1]],
                    blocker_incarnations: vec![blocker_incarnations[1]],
                },
            ];
            assert_eq!(
                matching_block_events(
                    &GameEvent::BlockersDeclared {
                        assignments: ordered,
                        blocker_incarnations,
                    },
                    &all_blockers,
                    &context,
                    &state,
                ),
                expected
            );
        }

        let unstamped_event = GameEvent::BlockersDeclared {
            assignments: vec![(ids[0], ids[2])],
            blocker_incarnations: Vec::new(),
        };
        assert_eq!(
            matching_block_events(&unstamped_event, &all_blockers, &context, &state),
            vec![GameEvent::BlockersDeclared {
                assignments: vec![(ids[0], ids[2])],
                blocker_incarnations: Vec::new(),
            }]
        );
    }

    #[test]
    fn becomes_blocked_trigger_events_split_per_non_flanking_blocker() {
        let mut state = setup();
        let attacker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Knight of Valor".to_string(),
            Zone::Battlefield,
        );
        let first_blocker = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "First Blocker".to_string(),
            Zone::Battlefield,
        );
        let second_blocker = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Second Blocker".to_string(),
            Zone::Battlefield,
        );
        let flanking_blocker = create_object(
            &mut state,
            CardId(4),
            PlayerId(1),
            "Flanking Blocker".to_string(),
            Zone::Battlefield,
        );
        for id in [attacker, first_blocker, second_blocker, flanking_blocker] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }
        state
            .objects
            .get_mut(&flanking_blocker)
            .unwrap()
            .keywords
            .push(Keyword::Flanking);
        let trigger = make_trigger(TriggerMode::BecomesBlocked)
            .valid_card(TargetFilter::SelfRef)
            .valid_target(TargetFilter::Typed(TypedFilter::creature().properties(
                vec![FilterProp::WithoutKeyword {
                    value: Keyword::Flanking,
                }],
            )));
        let event = GameEvent::BlockersDeclared {
            assignments: vec![
                (first_blocker, attacker),
                (second_blocker, attacker),
                (flanking_blocker, attacker),
            ],
            blocker_incarnations: Vec::new(),
        };

        let matched = matching_becomes_blocked_events(
            &event,
            &trigger,
            &test_trigger_source_context(&state, attacker),
            &state,
        );

        // CR 509.3d: the per-blocker form now emits the disambiguated
        // `AttackerBecameBlockedByFilteredBlocker` event (carrying both ids)
        // instead of a re-wrapped `BlockersDeclared`, so "that creature"/"the
        // other creature" resolution never has to infer orientation.
        assert_eq!(
            matched,
            vec![
                GameEvent::AttackerBecameBlockedByFilteredBlocker {
                    attacker,
                    blocker: first_blocker,
                },
                GameEvent::AttackerBecameBlockedByFilteredBlocker {
                    attacker,
                    blocker: second_blocker,
                },
            ]
        );
    }

    /// CR 509.3c: a bare "becomes blocked" trigger (no by-a-creature qualifier,
    /// i.e. `valid_target: None` — Bushido CR 702.45a, Rampage CR 702.23a) triggers
    /// only ONCE per combat for the attacker, even when multiple creatures block it.
    /// The matcher must collapse a multi-blocker assignment to a single event;
    /// firing once per blocker double-pumps Bushido (a double-blocked Bushido 2
    /// would wrongly become 6/6 instead of 4/4) and over-counts Rampage.
    #[test]
    fn becomes_blocked_trigger_fires_once_for_bare_form_when_multi_blocked() {
        let mut state = setup();
        let attacker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bushido Samurai".to_string(),
            Zone::Battlefield,
        );
        let first_blocker = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "First Blocker".to_string(),
            Zone::Battlefield,
        );
        let second_blocker = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Second Blocker".to_string(),
            Zone::Battlefield,
        );
        for id in [attacker, first_blocker, second_blocker] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }
        // Bare "becomes blocked": self-scoped, no blocker qualifier (valid_target None).
        let trigger = make_trigger(TriggerMode::BecomesBlocked).valid_card(TargetFilter::SelfRef);
        let event = GameEvent::BlockersDeclared {
            assignments: vec![(first_blocker, attacker), (second_blocker, attacker)],
            blocker_incarnations: Vec::new(),
        };

        let matched = matching_becomes_blocked_events(
            &event,
            &trigger,
            &test_trigger_source_context(&state, attacker),
            &state,
        );

        assert_eq!(
            matched,
            vec![GameEvent::AttackerBecameBlocked {
                attacker,
                attacker_incarnation: Some(state.objects[&attacker].incarnation),
            }],
            "CR 509.3c: bare 'becomes blocked' fires once per combat, not once per blocker"
        );
    }

    /// CR 509.3d: `TargetFilter::Player` (surfaced by effect-text lowering for
    /// "target opponent"/"target player") is never a real CR 509 blocker/attacker
    /// filter. `combat_filter` must strip it while preserving genuine object
    /// filters.
    #[test]
    fn combat_filter_excludes_player_keeps_object_filters() {
        let mut t = make_trigger(TriggerMode::BecomesBlocked);
        assert!(
            combat_filter(&t).is_none(),
            "None valid_target => no combat filter"
        );
        t.valid_target = Some(TargetFilter::Player);
        assert!(
            combat_filter(&t).is_none(),
            "Player is never a CR 509 combat filter"
        );
        let typed = TargetFilter::Typed(TypedFilter::creature());
        t.valid_target = Some(typed.clone());
        assert_eq!(combat_filter(&t), Some(&typed));
    }

    /// CR 509.3d: a spurious `TargetFilter::Player` on a `Blocks` trigger (e.g.
    /// Goblin Cadets' "target opponent" effect surfacing Player) must not act as
    /// an attacker filter — the block-half must fire identically to the no-filter
    /// case (Nascent Metamorph / Vraska's Conquistador regression).
    #[test]
    fn matching_block_events_treats_player_filter_as_no_filter() {
        let mut state = setup();
        let blocker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Blocker".to_string(),
            Zone::Battlefield,
        );
        let attacker = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        let second_attacker = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Second attacker".to_string(),
            Zone::Battlefield,
        );
        let event = GameEvent::BlockersDeclared {
            assignments: vec![(blocker, attacker), (blocker, second_attacker)],
            blocker_incarnations: Vec::new(),
        };
        let no_filter = make_trigger(TriggerMode::Blocks).valid_card(TargetFilter::SelfRef);
        let mut player_filter = make_trigger(TriggerMode::Blocks).valid_card(TargetFilter::SelfRef);
        player_filter.valid_target = Some(TargetFilter::Player);

        let baseline = matching_block_events(
            &event,
            &no_filter,
            &test_trigger_source_context(&state, blocker),
            &state,
        );
        assert_eq!(baseline.len(), 1);
        // Reach guard: the block event genuinely matches for the no-filter case.
        assert!(
            !baseline.is_empty(),
            "reach guard: block event must match the bare trigger"
        );
        assert_eq!(
            matching_block_events(
                &event,
                &player_filter,
                &test_trigger_source_context(&state, blocker),
                &state
            ),
            baseline,
            "a spurious Player valid_target must not filter the attacker side"
        );
    }

    /// CR 509.3c/509.3d: a spurious `TargetFilter::Player` on a `BecomesBlocked`
    /// trigger must be treated as the BARE once-per-combat form (not the
    /// per-blocker form), so it collapses multi-blocker assignments identically
    /// to the no-filter case.
    #[test]
    fn matching_becomes_blocked_events_treats_player_filter_as_bare_form() {
        let mut state = setup();
        let attacker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        let first_blocker = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "First Blocker".to_string(),
            Zone::Battlefield,
        );
        let second_blocker = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Second Blocker".to_string(),
            Zone::Battlefield,
        );
        let event = GameEvent::BlockersDeclared {
            assignments: vec![(first_blocker, attacker), (second_blocker, attacker)],
            blocker_incarnations: Vec::new(),
        };
        let bare = make_trigger(TriggerMode::BecomesBlocked).valid_card(TargetFilter::SelfRef);
        let mut player_filter =
            make_trigger(TriggerMode::BecomesBlocked).valid_card(TargetFilter::SelfRef);
        player_filter.valid_target = Some(TargetFilter::Player);

        let baseline = matching_becomes_blocked_events(
            &event,
            &bare,
            &test_trigger_source_context(&state, attacker),
            &state,
        );
        // Reach guard: the bare form collapses to exactly one attacker firing.
        assert_eq!(
            baseline,
            vec![GameEvent::AttackerBecameBlocked {
                attacker,
                attacker_incarnation: Some(state.objects[&attacker].incarnation),
            }],
            "reach guard: bare becomes-blocked fires once per combat"
        );
        assert_eq!(
            matching_becomes_blocked_events(
                &event,
                &player_filter,
                &test_trigger_source_context(&state, attacker),
                &state
            ),
            baseline,
            "a spurious Player valid_target must not turn a bare trigger per-blocker"
        );
    }

    /// CR 509.3e: the blocker-count matcher fails closed on shapes the parser
    /// never emits but a deserialized definition could carry: a zero threshold,
    /// and a batched definition (the count form fires per attacker, so a batched
    /// collector would hand it an unnarrowed event). Reach: the same event and
    /// definition fire once with a valid threshold.
    #[test]
    fn blocker_count_matcher_fails_closed_on_zero_or_batched() {
        let mut state = setup();
        let attacker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        let blockers: Vec<ObjectId> = (2..4)
            .map(|n| {
                create_object(
                    &mut state,
                    CardId(n),
                    PlayerId(1),
                    "Blocker".to_string(),
                    Zone::Battlefield,
                )
            })
            .collect();
        state.combat = Some(crate::game::combat::CombatState {
            attackers: vec![crate::game::combat::AttackerInfo::attacking_player(
                attacker,
                PlayerId(1),
            )],
            ..Default::default()
        });
        let event = GameEvent::BlockersDeclared {
            assignments: blockers
                .iter()
                .map(|blocker| (*blocker, attacker))
                .collect(),
            blocker_incarnations: Vec::new(),
        };
        let context = test_trigger_source_context(&state, attacker);
        let mut trigger =
            make_trigger(TriggerMode::BecomesBlocked).valid_card(TargetFilter::SelfRef);
        trigger.blocker_count = Some(BlockerCountThreshold {
            minimum: 2,
            blocker: None,
        });
        assert_eq!(
            matching_becomes_blocked_events(&event, &trigger, &context, &state),
            vec![GameEvent::AttackerBecameBlocked {
                attacker,
                attacker_incarnation: Some(state.objects[&attacker].incarnation),
            }],
            "reach: two blockers cross a threshold of two once"
        );
        let mut zero = trigger.clone();
        zero.blocker_count = Some(BlockerCountThreshold {
            minimum: 0,
            blocker: None,
        });
        assert!(matching_becomes_blocked_events(&event, &zero, &context, &state).is_empty());
        let mut batched = trigger;
        batched.batched = true;
        assert!(matching_becomes_blocked_events(&event, &batched, &context, &state).is_empty());
    }

    /// CR 509.3c: the bare "becomes blocked" form must still fire when an EFFECT
    /// makes the attacker become blocked (`AttackerBecameBlocked`). A
    /// spurious `TargetFilter::Player` surfaced by effect-text lowering (Goblin
    /// Cadets' "target opponent gains control of it") must NOT be mistaken for a
    /// genuine CR 509 blocker filter and suppress the firing. Reverting the
    /// `combat_filter(trigger).is_some()` guard to the raw
    /// `trigger.valid_target.is_some()` check makes this assertion fail (the
    /// Player-artifact would wrongly stop the trigger entirely).
    #[test]
    fn matching_becomes_blocked_events_effect_driven_block_ignores_player_filter_artifact() {
        let mut state = setup();
        let attacker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        let event = GameEvent::AttackerBecameBlocked {
            attacker,
            attacker_incarnation: None,
        };
        let bare = make_trigger(TriggerMode::BecomesBlocked).valid_card(TargetFilter::SelfRef);
        let mut player_filter =
            make_trigger(TriggerMode::BecomesBlocked).valid_card(TargetFilter::SelfRef);
        player_filter.valid_target = Some(TargetFilter::Player);

        let baseline = matching_becomes_blocked_events(
            &event,
            &bare,
            &test_trigger_source_context(&state, attacker),
            &state,
        );
        // Reach guard: the bare form genuinely fires on an effect-driven block.
        assert_eq!(
            baseline,
            vec![event.clone()],
            "reach guard: bare becomes-blocked fires on an effect-driven block"
        );
        assert_eq!(
            matching_becomes_blocked_events(
                &event,
                &player_filter,
                &test_trigger_source_context(&state, attacker),
                &state
            ),
            baseline,
            "a spurious Player valid_target must not suppress an effect-driven bare firing"
        );
    }

    #[test]
    fn attacker_unblocked_matches_when_source_is_not_blocked() {
        let mut state = setup();
        let attacker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Attacker".to_string(),
            Zone::Battlefield,
        );

        // Set up combat state with our attacker
        state.combat = Some(crate::game::combat::CombatState {
            attackers: vec![crate::game::combat::AttackerInfo::attacking_player(
                attacker,
                PlayerId(1),
            )],
            ..Default::default()
        });

        // No blockers assigned to attacker
        let event = GameEvent::BlockersDeclared {
            assignments: vec![],
            blocker_incarnations: Vec::new(),
        };
        let trigger = make_trigger(TriggerMode::AttackerUnblocked);
        assert!(match_attacker_unblocked(
            &event,
            &trigger,
            &test_trigger_source_context(&state, attacker),
            &state
        ));
    }

    #[test]
    fn attacker_unblocked_uses_sticky_combat_blocked_state() {
        let mut state = setup();
        let attacker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Attacker".to_string(),
            Zone::Battlefield,
        );

        let mut attacker_info =
            crate::game::combat::AttackerInfo::attacking_player(attacker, PlayerId(1));
        attacker_info.blocked = true;
        state.combat = Some(crate::game::combat::CombatState {
            attackers: vec![attacker_info],
            ..Default::default()
        });

        let event = GameEvent::BlockersDeclared {
            assignments: vec![],
            blocker_incarnations: Vec::new(),
        };
        let trigger = make_trigger(TriggerMode::AttackerUnblocked);
        assert!(!match_attacker_unblocked(
            &event,
            &trigger,
            &test_trigger_source_context(&state, attacker),
            &state
        ));
    }

    #[test]
    fn you_attack_unblocked_matches_opponent_creature_attacking_you_unblocked() {
        let mut state = setup();
        let jewel = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Coveted Jewel".to_string(),
            Zone::Battlefield,
        );
        let attacker = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state.combat = Some(crate::game::combat::CombatState {
            attackers: vec![crate::game::combat::AttackerInfo::attacking_player(
                attacker,
                PlayerId(0),
            )],
            ..Default::default()
        });
        let mut trigger = make_trigger(TriggerMode::YouAttackUnblocked);
        trigger.batched = true;
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::Opponent),
        ));
        trigger.attack_target_filter = Some(crate::types::triggers::AttackTargetFilter::Player);
        trigger.valid_target = Some(TargetFilter::Controller);
        let event = GameEvent::BlockersDeclared {
            assignments: vec![],
            blocker_incarnations: Vec::new(),
        };
        assert!(match_you_attack_unblocked(
            &event,
            &trigger,
            &test_trigger_source_context(&state, jewel),
            &state
        ));
    }

    #[test]
    fn you_attack_unblocked_rejects_opponent_attacking_other_player() {
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        let jewel = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Coveted Jewel".to_string(),
            Zone::Battlefield,
        );
        let attacker = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state.combat = Some(crate::game::combat::CombatState {
            attackers: vec![crate::game::combat::AttackerInfo::attacking_player(
                attacker,
                PlayerId(2),
            )],
            ..Default::default()
        });
        let mut trigger = make_trigger(TriggerMode::YouAttackUnblocked);
        trigger.batched = true;
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::Opponent),
        ));
        trigger.attack_target_filter = Some(crate::types::triggers::AttackTargetFilter::Player);
        trigger.valid_target = Some(TargetFilter::Controller);
        let event = GameEvent::BlockersDeclared {
            assignments: vec![],
            blocker_incarnations: Vec::new(),
        };

        assert!(
            !match_you_attack_unblocked(
                &event,
                &trigger,
                &test_trigger_source_context(&state, jewel),
                &state
            ),
            "attack you must require the source controller as defending player"
        );
    }

    #[test]
    fn you_attack_unblocked_rejects_blocked_opponent_attacker() {
        let mut state = setup();
        let jewel = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Coveted Jewel".to_string(),
            Zone::Battlefield,
        );
        let attacker = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let blocker = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Blocker".to_string(),
            Zone::Battlefield,
        );
        let mut attacker_info =
            crate::game::combat::AttackerInfo::attacking_player(attacker, PlayerId(0));
        attacker_info.blocked = true;
        state.combat = Some(crate::game::combat::CombatState {
            attackers: vec![attacker_info],
            ..Default::default()
        });
        let mut trigger = make_trigger(TriggerMode::YouAttackUnblocked);
        trigger.batched = true;
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::Opponent),
        ));
        trigger.attack_target_filter = Some(crate::types::triggers::AttackTargetFilter::Player);
        let event = GameEvent::BlockersDeclared {
            assignments: vec![(blocker, attacker)],
            blocker_incarnations: Vec::new(),
        };
        assert!(!match_you_attack_unblocked(
            &event,
            &trigger,
            &test_trigger_source_context(&state, jewel),
            &state
        ));
    }

    #[test]
    fn exiled_matches_zone_change_to_exile() {
        let state = setup();
        let event = zone_changed_event(
            ObjectId(5),
            Zone::Battlefield,
            Zone::Exile,
            Vec::new(),
            Vec::new(),
        );
        let trigger = make_trigger(TriggerMode::Exiled);
        assert!(match_exiled(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(5)),
            &state
        ));
    }

    #[test]
    fn exiled_does_not_match_other_zones() {
        let state = setup();
        let event = zone_changed_event(
            ObjectId(5),
            Zone::Battlefield,
            Zone::Graveyard,
            Vec::new(),
            Vec::new(),
        );
        let trigger = make_trigger(TriggerMode::Exiled);
        assert!(!match_exiled(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(5)),
            &state
        ));
    }

    /// CR 701.17a + CR 701.17c: the matcher keys on the mill ACTION, so it fires
    /// for a diverted destination too — and no longer reads the zone shape it
    /// used to require.
    #[test]
    fn milled_matches_the_mill_action_whatever_zone_the_card_reached() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::Milled);
        for to in [Zone::Graveyard, Zone::Exile] {
            let event = GameEvent::Milled {
                player_id: PlayerId(0),
                object_id: ObjectId(5),
                to,
            };
            assert!(
                match_milled(
                    &event,
                    &trigger,
                    &test_trigger_source_context(&state, ObjectId(1)),
                    &state
                ),
                "a mill that landed in {to:?} is still a mill (CR 701.17c)"
            );
        }
    }

    /// The library→graveyard zone shape is no longer the mill's trigger event —
    /// `keys_from_event` stopped routing it here and the matcher stopped reading
    /// it. A `ZoneChanged` must not match on either origin.
    #[test]
    fn milled_does_not_match_a_zone_change() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::Milled);
        for from in [Zone::Library, Zone::Hand] {
            let event =
                zone_changed_event(ObjectId(5), from, Zone::Graveyard, Vec::new(), Vec::new());
            assert!(
                !match_milled(
                    &event,
                    &trigger,
                    &test_trigger_source_context(&state, ObjectId(1)),
                    &state
                ),
                "a {from:?}→graveyard ZoneChanged is not the mill action event"
            );
        }
    }

    #[test]
    fn always_matcher_returns_true() {
        let state = setup();
        let event = GameEvent::GameStarted;
        let trigger = make_trigger(TriggerMode::Always);
        assert!(match_always(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn taps_for_mana_matches_tapped_for_mana() {
        let state = setup();
        let source = ObjectId(5);
        let event = GameEvent::TappedForMana {
            player_id: PlayerId(0),
            source_id: source,
            produced: vec![crate::types::mana::ManaType::Green],
            tap_state: ManaTapState::FromTap,
        };
        let trigger = make_trigger(TriggerMode::TapsForMana);
        assert!(match_taps_for_mana(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn taps_for_mana_matches_valid_card_filter() {
        let mut state = setup();
        let aura = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Wild Growth".to_string(),
            Zone::Battlefield,
        );
        let enchanted_land = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&aura).unwrap().attached_to = Some(enchanted_land.into());

        let event = GameEvent::TappedForMana {
            player_id: PlayerId(0),
            source_id: enchanted_land,
            produced: vec![crate::types::mana::ManaType::Green],
            tap_state: ManaTapState::FromTap,
        };

        let mut trigger = make_trigger(TriggerMode::TapsForMana);
        trigger.valid_card = Some(TargetFilter::AttachedTo);
        assert!(match_taps_for_mana(
            &event,
            &trigger,
            &test_trigger_source_context(&state, aura),
            &state
        ));
    }

    #[test]
    fn taps_for_mana_respects_player_filter() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(5),
            PlayerId(0),
            "Mana Flare".to_string(),
            Zone::Battlefield,
        );
        let tapped_land = create_object(
            &mut state,
            CardId(7),
            PlayerId(1),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&tapped_land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        let event = GameEvent::TappedForMana {
            player_id: PlayerId(1),
            source_id: tapped_land,
            produced: vec![crate::types::mana::ManaType::Green],
            tap_state: ManaTapState::FromTap,
        };

        let mut trigger = make_trigger(TriggerMode::TapsForMana);
        trigger.valid_target = Some(TargetFilter::Controller);
        trigger.valid_card = Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Land)));
        assert!(!match_taps_for_mana(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn taps_for_mana_ignores_non_mana_ability_production() {
        let state = setup();
        let source = ObjectId(5);
        // Mana produced by a triggered ability effect, not a mana ability
        // activation, emits `ManaAdded` (per-unit pool accounting) but never
        // `TappedForMana` — so the matcher must not fire on it.
        let event = GameEvent::ManaAdded {
            player_id: PlayerId(0),
            mana_type: crate::types::mana::ManaType::Green,
            source_id: source,
            tap_state: ManaTapState::NotFromTap,
        };
        let trigger = make_trigger(TriggerMode::TapsForMana);
        assert!(!match_taps_for_mana(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn taps_for_mana_respects_produced_color_filter() {
        let state = setup();
        let source = ObjectId(5);
        let colorless_event = GameEvent::TappedForMana {
            player_id: PlayerId(0),
            source_id: source,
            produced: vec![crate::types::mana::ManaType::Colorless],
            tap_state: ManaTapState::FromTap,
        };
        let green_event = GameEvent::TappedForMana {
            player_id: PlayerId(0),
            source_id: source,
            produced: vec![crate::types::mana::ManaType::Green],
            tap_state: ManaTapState::FromTap,
        };

        let mut trigger = make_trigger(TriggerMode::TapsForMana);
        trigger.taps_for_mana_produced = Some(vec![crate::types::mana::ManaType::Colorless]);

        assert!(match_taps_for_mana(
            &colorless_event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
        assert!(!match_taps_for_mana(
            &green_event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn drawn_respects_opponent_filter() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(5),
            PlayerId(0),
            "Underworld Dreams".to_string(),
            Zone::Battlefield,
        );

        let mut trigger = make_trigger(TriggerMode::Drawn);
        trigger.valid_target = Some(TargetFilter::Typed(
            TypedFilter::default().controller(crate::types::ability::ControllerRef::Opponent),
        ));

        let opponent_event = GameEvent::CardDrawn {
            player_id: PlayerId(1),
            object_id: ObjectId(20),
            nth_in_turn: 1,
            nth_in_step: 1,
        };
        assert!(match_drawn(
            &opponent_event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        let controller_event = GameEvent::CardDrawn {
            player_id: PlayerId(0),
            object_id: ObjectId(21),
            nth_in_turn: 1,
            nth_in_step: 1,
        };
        assert!(!match_drawn(
            &controller_event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn shuffled_matches_player_performed_action_event() {
        let state = setup();
        let event = GameEvent::PlayerPerformedAction {
            player_id: PlayerId(0),
            action: PlayerActionKind::ShuffledLibrary,
            look_count: None,
            scry_bottom_count: None,
            scry_top_count: None,
        };
        let trigger = make_trigger(TriggerMode::Shuffled);
        assert!(match_shuffled(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn shuffled_rejects_opponent_when_valid_target_is_controller() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Cosis Trickster".to_string(),
            Zone::Battlefield,
        );
        // "Whenever an opponent shuffles" — valid_target filters for opponent
        let mut trigger = make_trigger(TriggerMode::Shuffled);
        trigger.valid_target = Some(TargetFilter::Typed(
            TypedFilter::default().controller(crate::types::ability::ControllerRef::Opponent),
        ));

        // Opponent shuffles — should fire
        let opp_event = GameEvent::PlayerPerformedAction {
            player_id: PlayerId(1),
            action: PlayerActionKind::ShuffledLibrary,
            look_count: None,
            scry_bottom_count: None,
            scry_top_count: None,
        };
        assert!(match_shuffled(
            &opp_event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        // Controller shuffles — should NOT fire
        let self_event = GameEvent::PlayerPerformedAction {
            player_id: PlayerId(0),
            action: PlayerActionKind::ShuffledLibrary,
            look_count: None,
            scry_bottom_count: None,
            scry_top_count: None,
        };
        assert!(!match_shuffled(
            &self_event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn shuffled_rejects_effect_resolved_event() {
        let state = setup();
        // The old EffectResolved event should no longer trigger match_shuffled
        let event = GameEvent::EffectResolved {
            kind: EffectKind::Shuffle,
            source_id: ObjectId(1),
            subject: None,
        };
        let trigger = make_trigger(TriggerMode::Shuffled);
        assert!(!match_shuffled(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn phase_trigger_matches_correct_phase() {
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::Phase);
        trigger.phase = Some(crate::types::phase::Phase::Upkeep);

        let event = GameEvent::PhaseChanged {
            phase: crate::types::phase::Phase::Upkeep,
        };
        assert!(match_phase(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));

        let wrong_phase_event = GameEvent::PhaseChanged {
            phase: crate::types::phase::Phase::Draw,
        };
        assert!(!match_phase(
            &wrong_phase_event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn pay_echo_is_promoted_to_real_matcher() {
        let registry = build_trigger_registry();
        assert!(trigger_matcher(TriggerMode::PayEcho).is_some());
        assert!(registry.contains_key(&TriggerMode::PayEcho));
    }

    #[test]
    fn pay_cumulative_upkeep_matcher_registered() {
        let registry = build_trigger_registry();
        assert!(trigger_matcher(TriggerMode::PayCumulativeUpkeep).is_some());
        assert!(registry.contains_key(&TriggerMode::PayCumulativeUpkeep));
    }

    #[test]
    fn phase_in_matcher_registered_and_matches_source() {
        let state = setup();
        let source = ObjectId(1);
        let trigger = make_trigger(TriggerMode::PhaseIn);
        let registry = build_trigger_registry();

        assert!(trigger_matcher(TriggerMode::PhaseIn).is_some());
        assert!(registry.contains_key(&TriggerMode::PhaseIn));
        assert!(match_phase_in(
            &GameEvent::PermanentPhasedIn { object_id: source },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
        assert!(!match_phase_in(
            &GameEvent::PermanentPhasedIn {
                object_id: ObjectId(2),
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn phase_in_matcher_observer_uses_valid_card_filter() {
        let mut state = setup();
        let observer = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Warp Watcher".to_string(),
            Zone::Battlefield,
        );
        let creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Phasing Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let trigger = make_trigger(TriggerMode::PhaseIn)
            .valid_card(TargetFilter::Typed(TypedFilter::creature()));

        assert!(match_phase_in(
            &GameEvent::PermanentPhasedIn {
                object_id: creature,
            },
            &trigger,
            &test_trigger_source_context(&state, observer),
            &state
        ));
        assert!(!match_phase_in(
            &GameEvent::PermanentPhasedIn {
                object_id: observer,
            },
            &trigger,
            &test_trigger_source_context(&state, observer),
            &state
        ));
    }

    #[test]
    fn phase_out_matcher_registered_and_matches_source() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Teferi's Imp Stand-In".to_string(),
            Zone::Battlefield,
        );
        let trigger = make_trigger(TriggerMode::PhaseOut);
        let registry = build_trigger_registry();

        assert!(trigger_matcher(TriggerMode::PhaseOut).is_some());
        assert!(registry.contains_key(&TriggerMode::PhaseOut));
        assert!(match_phase_out(
            &GameEvent::PermanentPhasedOut {
                object_id: source,
                indirect: false,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
        assert!(!match_phase_out(
            &GameEvent::PermanentPhasedOut {
                object_id: ObjectId(2),
                indirect: false,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        let self_ref_trigger =
            make_trigger(TriggerMode::PhaseOut).valid_card(TargetFilter::SelfRef);
        state.objects.get_mut(&source).unwrap().phase_status =
            crate::game::game_object::PhaseStatus::PhasedOut {
                cause: crate::game::game_object::PhaseOutCause::Directly,
            };
        assert!(match_phase_out(
            &GameEvent::PermanentPhasedOut {
                object_id: source,
                indirect: false,
            },
            &self_ref_trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn counter_player_added_all_matcher_matches_energy_gain() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Fabrication Module".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::CounterPlayerAddedAll);
        trigger.valid_target = Some(TargetFilter::Controller);
        let registry = build_trigger_registry();

        assert!(trigger_matcher(TriggerMode::CounterPlayerAddedAll).is_some());
        assert!(registry.contains_key(&TriggerMode::CounterPlayerAddedAll));

        // Should fire on energy gain for the controller
        assert!(match_counter_player_added_all(
            &GameEvent::EnergyChanged {
                player: PlayerId(0),
                delta: 2,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        // Should NOT fire on energy loss (delta <= 0)
        assert!(!match_counter_player_added_all(
            &GameEvent::EnergyChanged {
                player: PlayerId(0),
                delta: -1,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        // Should NOT fire on non-energy player counters.
        assert!(!match_counter_player_added_all(
            &GameEvent::PlayerCounterChanged {
                player: PlayerId(0),
                counter_kind: PlayerCounterKind::Poison,
                delta: 1,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        // Should NOT fire for a different player
        assert!(!match_counter_player_added_all(
            &GameEvent::EnergyChanged {
                player: PlayerId(1),
                delta: 3,
            },
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn phase_trigger_valid_target_scopes_active_player() {
        let mut state = setup();
        let aura = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Paradox Haze".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&aura).unwrap().attached_to = Some(AttachTarget::Player(PlayerId(1)));
        let mut trigger = make_trigger(TriggerMode::Phase);
        trigger.phase = Some(crate::types::phase::Phase::Upkeep);
        trigger.valid_target = Some(TargetFilter::AttachedTo);
        let event = GameEvent::PhaseChanged {
            phase: crate::types::phase::Phase::Upkeep,
        };

        state.active_player = PlayerId(0);
        assert!(!match_phase(
            &event,
            &trigger,
            &test_trigger_source_context(&state, aura),
            &state
        ));

        state.active_player = PlayerId(1);
        assert!(match_phase(
            &event,
            &trigger,
            &test_trigger_source_context(&state, aura),
            &state
        ));
    }

    #[test]
    fn target_filter_matches_creature() {
        let mut state = setup();
        let creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let filter = TargetFilter::Typed(TypedFilter::creature());
        assert!(target_filter_matches_object(
            &state,
            creature,
            &filter,
            &test_trigger_source_context(&state, ObjectId(99))
        ));

        let land_filter = TargetFilter::Typed(TypedFilter::land());
        assert!(!target_filter_matches_object(
            &state,
            creature,
            &land_filter,
            &test_trigger_source_context(&state, ObjectId(99))
        ));
    }

    #[test]
    fn target_filter_self_ref() {
        let mut state = setup();
        let obj_id = create_object(
            &mut state,
            CardId(5),
            PlayerId(0),
            "Self Card".to_string(),
            Zone::Battlefield,
        );
        let filter = TargetFilter::SelfRef;
        // SelfRef matches when object_id == source_id
        assert!(target_filter_matches_object(
            &state,
            obj_id,
            &filter,
            &test_trigger_source_context(&state, obj_id)
        ));
        // Does not match when source is different
        assert!(!target_filter_matches_object(
            &state,
            obj_id,
            &filter,
            &test_trigger_source_context(&state, ObjectId(999))
        ));
    }

    #[test]
    fn commit_crime_matcher_fires_for_controller() {
        let mut state = setup();
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Criminal".to_string(),
            Zone::Battlefield,
        );

        let event = GameEvent::CrimeCommitted {
            player_id: PlayerId(0),
        };
        // "whenever you commit a crime" → valid_target = Controller
        let trigger = make_trigger(TriggerMode::CommitCrime).valid_target(TargetFilter::Controller);

        assert!(match_commit_crime(
            &event,
            &trigger,
            &test_trigger_source_context(&state, obj_id),
            &state
        ));
    }

    #[test]
    fn commit_crime_matcher_ignores_opponent_crime() {
        let mut state = setup();
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Criminal".to_string(),
            Zone::Battlefield,
        );

        // Opponent committed the crime; controller-scoped trigger must not fire.
        let event = GameEvent::CrimeCommitted {
            player_id: PlayerId(1),
        };
        // "whenever you commit a crime" → valid_target = Controller
        let trigger = make_trigger(TriggerMode::CommitCrime).valid_target(TargetFilter::Controller);

        assert!(!match_commit_crime(
            &event,
            &trigger,
            &test_trigger_source_context(&state, obj_id),
            &state
        ));
    }

    #[test]
    fn commit_crime_matcher_opponent_scope_fires_for_opponent() {
        let mut state = setup();
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Patrolling Peacemaker".to_string(),
            Zone::Battlefield,
        );

        // Opponent (PlayerId(1)) commits the crime — should fire.
        let event = GameEvent::CrimeCommitted {
            player_id: PlayerId(1),
        };
        // "whenever an opponent commits a crime" → valid_target = Typed(Opponent)
        let trigger = make_trigger(TriggerMode::CommitCrime).valid_target(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::Opponent),
        ));

        assert!(match_commit_crime(
            &event,
            &trigger,
            &test_trigger_source_context(&state, obj_id),
            &state
        ));
    }

    #[test]
    fn commit_crime_matcher_opponent_scope_ignores_controller_crime() {
        let mut state = setup();
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Patrolling Peacemaker".to_string(),
            Zone::Battlefield,
        );

        // Controller (PlayerId(0)) commits — opponent-scoped trigger must NOT fire.
        let event = GameEvent::CrimeCommitted {
            player_id: PlayerId(0),
        };
        let trigger = make_trigger(TriggerMode::CommitCrime).valid_target(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::Opponent),
        ));

        assert!(!match_commit_crime(
            &event,
            &trigger,
            &test_trigger_source_context(&state, obj_id),
            &state
        ));
    }

    #[test]
    fn commit_crime_matcher_any_player_scope_fires_for_either() {
        let mut state = setup();
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Tarnation".to_string(),
            Zone::Battlefield,
        );

        // "whenever a player commits a crime" → valid_target = Player (any player)
        let trigger = make_trigger(TriggerMode::CommitCrime).valid_target(TargetFilter::Player);

        let own_crime = GameEvent::CrimeCommitted {
            player_id: PlayerId(0),
        };
        let opp_crime = GameEvent::CrimeCommitted {
            player_id: PlayerId(1),
        };

        assert!(match_commit_crime(
            &own_crime,
            &trigger,
            &test_trigger_source_context(&state, obj_id),
            &state
        ));
        assert!(match_commit_crime(
            &opp_crime,
            &trigger,
            &test_trigger_source_context(&state, obj_id),
            &state
        ));
    }

    // --- Counter filter tests ---

    #[test]
    fn counter_filter_threshold_crossing() {
        use crate::types::ability::CounterTriggerFilter;
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);
        let saga_id = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Saga".to_string(),
            Zone::Battlefield,
        );
        // Saga now has 1 lore counter (counter was just added: 0 → 1)
        state
            .objects
            .get_mut(&saga_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(crate::types::counter::CounterType::Lore, 1);

        let event = GameEvent::CounterAdded {
            object_id: saga_id,
            counter_type: crate::types::counter::CounterType::Lore,
            count: 1,
            actor: PlayerId(0),
            instruction_lead: None,
            zone: None,
            battlefield_incarnation: Default::default(),
        };

        // Trigger for chapter 1 (threshold=1) should fire: 0 < 1 <= 1
        let trigger_ch1 = TriggerDefinition::new(TriggerMode::CounterAdded)
            .valid_card(TargetFilter::SelfRef)
            .counter_filter(CounterTriggerFilter {
                counter_type: crate::types::counter::CounterType::Lore,
                threshold: Some(1),
            });
        assert!(match_counter_added(
            &event,
            &trigger_ch1,
            &test_trigger_source_context(&state, saga_id),
            &state
        ));

        // Trigger for chapter 2 (threshold=2) should NOT fire: 0 < 2, but 2 > 1
        let trigger_ch2 = TriggerDefinition::new(TriggerMode::CounterAdded)
            .valid_card(TargetFilter::SelfRef)
            .counter_filter(CounterTriggerFilter {
                counter_type: crate::types::counter::CounterType::Lore,
                threshold: Some(2),
            });
        assert!(!match_counter_added(
            &event,
            &trigger_ch2,
            &test_trigger_source_context(&state, saga_id),
            &state
        ));
    }

    /// CR 702.155a: a read-ahead Saga that entered at chapter N this turn
    /// (0 -> N lore counters) triggers only the exact-count chapter N; the
    /// crossed-over chapters 1..N-1 are suppressed. A non-read-ahead Saga that
    /// jumps to N this turn still fires every crossed chapter.
    #[test]
    fn read_ahead_suppresses_skipped_chapters_on_enter_turn() {
        use crate::types::ability::CounterTriggerFilter;
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);
        let chapter = |n: u32| {
            TriggerDefinition::new(TriggerMode::CounterAdded)
                .valid_card(TargetFilter::SelfRef)
                .counter_filter(CounterTriggerFilter {
                    counter_type: crate::types::counter::CounterType::Lore,
                    threshold: Some(n),
                })
        };

        // Read-ahead Saga that entered this turn at chapter 3 (0 -> 3 at once).
        let saga_id = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Read-Ahead Saga".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&saga_id).unwrap();
            obj.keywords.push(Keyword::ReadAhead);
            obj.counters_mut(Reader::Outside)
                .insert(crate::types::counter::CounterType::Lore, 3);
        }
        let event = GameEvent::CounterAdded {
            object_id: saga_id,
            counter_type: crate::types::counter::CounterType::Lore,
            count: 3,
            actor: PlayerId(0),
            instruction_lead: None,
            zone: None,
            battlefield_incarnation: Default::default(),
        };
        assert!(
            match_counter_added(
                &event,
                &chapter(3),
                &test_trigger_source_context(&state, saga_id),
                &state
            ),
            "chapter 3 (exact count) fires"
        );
        assert!(
            !match_counter_added(
                &event,
                &chapter(1),
                &test_trigger_source_context(&state, saga_id),
                &state
            ),
            "chapter 1 suppressed on read-ahead enter-turn"
        );
        assert!(
            !match_counter_added(
                &event,
                &chapter(2),
                &test_trigger_source_context(&state, saga_id),
                &state
            ),
            "chapter 2 suppressed on read-ahead enter-turn"
        );

        // A non-read-ahead Saga that jumps 0 -> 3 this turn still fires chapter 1.
        let normal_id = crate::game::zones::create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Normal Saga".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&normal_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(crate::types::counter::CounterType::Lore, 3);
        let normal_event = GameEvent::CounterAdded {
            object_id: normal_id,
            counter_type: crate::types::counter::CounterType::Lore,
            count: 3,
            actor: PlayerId(0),
            instruction_lead: None,
            zone: None,
            battlefield_incarnation: Default::default(),
        };
        assert!(
            match_counter_added(
                &normal_event,
                &chapter(1),
                &test_trigger_source_context(&state, normal_id),
                &state
            ),
            "non-read-ahead Saga still fires chapter 1 on a 0->3 jump"
        );

        // CR 702.155a is scoped to chapter (lore) abilities: a non-Lore
        // thresholded trigger on the same Read-Ahead Saga must NOT be suppressed
        // on its enter turn. Give the read-ahead Saga a 0 -> 2 +1/+1 jump and a
        // +1/+1 threshold-1 trigger; it fires (0 < 1 <= 2) despite threshold != current.
        state
            .objects
            .get_mut(&saga_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(crate::types::counter::CounterType::Plus1Plus1, 2);
        let p1p1_event = GameEvent::CounterAdded {
            object_id: saga_id,
            counter_type: crate::types::counter::CounterType::Plus1Plus1,
            count: 2,
            actor: PlayerId(0),
            instruction_lead: None,
            zone: None,
            battlefield_incarnation: Default::default(),
        };
        let p1p1_trigger = TriggerDefinition::new(TriggerMode::CounterAdded)
            .valid_card(TargetFilter::SelfRef)
            .counter_filter(CounterTriggerFilter {
                counter_type: crate::types::counter::CounterType::Plus1Plus1,
                threshold: Some(1),
            });
        assert!(
            match_counter_added(&p1p1_event, &p1p1_trigger, &test_trigger_source_context(&state, saga_id), &state),
            "non-Lore thresholded trigger on a Read-Ahead Saga is not suppressed (CR 702.155a is lore-only)"
        );
    }

    #[test]
    fn counter_filter_double_addition() {
        use crate::types::ability::CounterTriggerFilter;
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);
        let saga_id = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Saga".to_string(),
            Zone::Battlefield,
        );
        // Saga now has 2 lore counters (added 2 at once, e.g., Vorinclex)
        state
            .objects
            .get_mut(&saga_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(crate::types::counter::CounterType::Lore, 2);

        let event = GameEvent::CounterAdded {
            object_id: saga_id,
            counter_type: crate::types::counter::CounterType::Lore,
            count: 2, // Added 2 at once
            actor: PlayerId(0),
            instruction_lead: None,
            zone: None,
            battlefield_incarnation: Default::default(),
        };

        // Both chapter 1 (threshold=1) and chapter 2 (threshold=2) should fire
        // because previous=0, current=2, so 0 < 1 <= 2 and 0 < 2 <= 2
        let trigger_ch1 = TriggerDefinition::new(TriggerMode::CounterAdded)
            .valid_card(TargetFilter::SelfRef)
            .counter_filter(CounterTriggerFilter {
                counter_type: crate::types::counter::CounterType::Lore,
                threshold: Some(1),
            });
        assert!(match_counter_added(
            &event,
            &trigger_ch1,
            &test_trigger_source_context(&state, saga_id),
            &state
        ));

        let trigger_ch2 = TriggerDefinition::new(TriggerMode::CounterAdded)
            .valid_card(TargetFilter::SelfRef)
            .counter_filter(CounterTriggerFilter {
                counter_type: crate::types::counter::CounterType::Lore,
                threshold: Some(2),
            });
        assert!(match_counter_added(
            &event,
            &trigger_ch2,
            &test_trigger_source_context(&state, saga_id),
            &state
        ));

        // Chapter 3 should NOT fire: 0 < 3 but 3 > 2
        let trigger_ch3 = TriggerDefinition::new(TriggerMode::CounterAdded)
            .valid_card(TargetFilter::SelfRef)
            .counter_filter(CounterTriggerFilter {
                counter_type: crate::types::counter::CounterType::Lore,
                threshold: Some(3),
            });
        assert!(!match_counter_added(
            &event,
            &trigger_ch3,
            &test_trigger_source_context(&state, saga_id),
            &state
        ));
    }

    #[test]
    fn counter_filter_ignores_wrong_type() {
        use crate::types::ability::CounterTriggerFilter;
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);
        let saga_id = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Saga".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&saga_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(crate::types::counter::CounterType::Plus1Plus1, 1);

        // +1/+1 counter added, but trigger filters for lore
        let event = GameEvent::CounterAdded {
            object_id: saga_id,
            counter_type: crate::types::counter::CounterType::Plus1Plus1,
            count: 1,
            actor: PlayerId(0),
            instruction_lead: None,
            zone: None,
            battlefield_incarnation: Default::default(),
        };

        let trigger = TriggerDefinition::new(TriggerMode::CounterAdded)
            .valid_card(TargetFilter::SelfRef)
            .counter_filter(CounterTriggerFilter {
                counter_type: crate::types::counter::CounterType::Lore,
                threshold: Some(1),
            });
        assert!(!match_counter_added(
            &event,
            &trigger,
            &test_trigger_source_context(&state, saga_id),
            &state
        ));
    }

    #[test]
    fn counter_filter_no_threshold() {
        use crate::types::ability::CounterTriggerFilter;
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);
        let saga_id = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Saga".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&saga_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(crate::types::counter::CounterType::Lore, 1);

        let event = GameEvent::CounterAdded {
            object_id: saga_id,
            counter_type: crate::types::counter::CounterType::Lore,
            count: 1,
            actor: PlayerId(0),
            instruction_lead: None,
            zone: None,
            battlefield_incarnation: Default::default(),
        };

        // Filter with no threshold fires on any addition of the matching type
        let trigger = TriggerDefinition::new(TriggerMode::CounterAdded)
            .valid_card(TargetFilter::SelfRef)
            .counter_filter(CounterTriggerFilter {
                counter_type: crate::types::counter::CounterType::Lore,
                threshold: None,
            });
        assert!(match_counter_added(
            &event,
            &trigger,
            &test_trigger_source_context(&state, saga_id),
            &state
        ));
    }

    #[test]
    fn is_chosen_creature_type_filter_matches() {
        let mut state = setup();

        // Metallic Mimic on battlefield with chosen type "Elf"
        let mimic = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Metallic Mimic".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&mimic)
            .unwrap()
            .chosen_attributes
            .push(crate::types::ability::ChosenAttribute::CreatureType(
                "Elf".to_string(),
            ));

        // Elf creature entering
        let elf = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Llanowar Elves".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&elf).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Creature);
            obj.card_types.subtypes.push("Elf".to_string());
        }

        // Non-elf creature
        let goblin = create_object(
            &mut state,
            CardId(12),
            PlayerId(0),
            "Goblin Guide".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&goblin).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Creature);
            obj.card_types.subtypes.push("Goblin".to_string());
        }

        let filter = TargetFilter::Typed(
            TypedFilter::creature()
                .properties(vec![FilterProp::Another, FilterProp::CHOSEN_CREATURE_TYPE]),
        );

        // Elf matches (is chosen type and is another creature)
        assert!(target_filter_matches_object(
            &state,
            elf,
            &filter,
            &test_trigger_source_context(&state, mimic),
        ));

        // Goblin doesn't match (wrong creature type)
        assert!(!target_filter_matches_object(
            &state,
            goblin,
            &filter,
            &test_trigger_source_context(&state, mimic)
        ));

        // Mimic doesn't match itself (Another filter)
        assert!(!target_filter_matches_object(
            &state,
            mimic,
            &filter,
            &test_trigger_source_context(&state, mimic),
        ));
    }

    #[test]
    fn is_chosen_creature_type_no_choice_rejects() {
        let mut state = setup();

        // Source with no chosen creature type
        let source = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "No Choice".to_string(),
            Zone::Battlefield,
        );

        let elf = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Llanowar Elves".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&elf).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Creature);
            obj.card_types.subtypes.push("Elf".to_string());
        }

        let filter = TargetFilter::Typed(
            TypedFilter::creature().properties(vec![FilterProp::CHOSEN_CREATURE_TYPE]),
        );

        // No chosen type → always rejects
        assert!(!target_filter_matches_object(
            &state,
            elf,
            &filter,
            &test_trigger_source_context(&state, source),
        ));
    }

    // -----------------------------------------------------------------------
    // BecomesTarget + valid_source (spell-only filtering)
    // -----------------------------------------------------------------------

    fn setup_with_named_spell_on_stack(
        name: &str,
        core_types: &[CoreType],
        subtypes: &[&str],
    ) -> (GameState, ObjectId) {
        let mut state = setup();
        let spell_id = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            name.to_string(),
            Zone::Stack,
        );
        if let Some(spell_obj) = state.objects.get_mut(&spell_id) {
            spell_obj
                .card_types
                .core_types
                .extend(core_types.iter().copied());
            spell_obj
                .card_types
                .subtypes
                .extend(subtypes.iter().map(|subtype| (*subtype).to_string()));
        }
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(100),
                ability: Some(Box::new(ResolvedAbility::new(
                    crate::types::ability::Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: crate::types::ability::TargetFilter::Controller,
                    },
                    vec![],
                    spell_id,
                    PlayerId(0),
                ))),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        (state, spell_id)
    }

    fn setup_with_spell_on_stack(is_aura_spell: bool) -> (GameState, ObjectId) {
        if is_aura_spell {
            setup_with_named_spell_on_stack("Pacifism", &[CoreType::Enchantment], &["Aura"])
        } else {
            setup_with_named_spell_on_stack("Lightning Bolt", &[CoreType::Instant], &[])
        }
    }

    fn setup_with_sorcery_on_stack() -> (GameState, ObjectId) {
        setup_with_named_spell_on_stack("Divination", &[CoreType::Sorcery], &[])
    }

    fn aura_stack_spell_filter() -> TargetFilter {
        TargetFilter::And {
            filters: vec![
                TargetFilter::StackSpell,
                TargetFilter::Typed(TypedFilter::default().subtype("Aura".to_string())),
            ],
        }
    }

    fn instant_or_sorcery_stack_spell_filter() -> TargetFilter {
        TargetFilter::And {
            filters: vec![
                TargetFilter::StackSpell,
                TargetFilter::Or {
                    filters: vec![
                        TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant)),
                        TargetFilter::Typed(TypedFilter::new(TypeFilter::Sorcery)),
                    ],
                },
            ],
        }
    }

    /// CR 115.1: "a spell or ability you control / an opponent controls" source
    /// filter — the shape the trigger parser emits for Valiant-style triggers.
    fn stack_source_filter(controller: ControllerRef) -> TargetFilter {
        TargetFilter::Or {
            filters: vec![
                TargetFilter::And {
                    filters: vec![
                        TargetFilter::StackSpell,
                        TargetFilter::Typed(TypedFilter::default().controller(controller.clone())),
                    ],
                },
                TargetFilter::StackAbility {
                    controller: Some(controller),
                    tag: None,
                    kind: None,
                },
            ],
        }
    }

    fn setup_with_ability_on_stack() -> (GameState, ObjectId) {
        let mut state = setup();
        let ability_id = ObjectId(60);
        state.stack.push_back(StackEntry {
            id: ability_id,
            source_id: ObjectId(10),
            controller: PlayerId(1),
            kind: StackEntryKind::ActivatedAbility {
                source_id: ObjectId(10),
                ability: Box::new(ResolvedAbility::new(
                    crate::types::ability::Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: crate::types::ability::TargetFilter::Controller,
                    },
                    vec![],
                    ObjectId(10),
                    PlayerId(1),
                )),
            },
        });
        (state, ability_id)
    }

    #[test]
    fn becomes_target_spell_only_matches_spell() {
        let (state, spell_id) = setup_with_spell_on_stack(false);
        // trigger_owner is the permanent with the trigger (e.g. Bonecrusher Giant)
        let trigger_owner = ObjectId(5);
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(TargetFilter::StackSpell);

        // Event: trigger_owner becomes the target of spell_id
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        // No valid_card, so fallback: event.object_id == source_id param
        assert!(match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_spell_only_matches_spell_source_object_id() {
        let (mut state, spell_id) = setup_with_spell_on_stack(false);
        let stack_entry_id = ObjectId(600);
        let Some(entry) = state.stack.front_mut() else {
            panic!("expected spell on stack");
        };
        entry.id = stack_entry_id;
        entry.source_id = spell_id;

        let trigger_owner = ObjectId(5);
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(TargetFilter::StackSpell);

        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_spell_only_rejects_ability() {
        let (state, ability_id) = setup_with_ability_on_stack();
        let trigger_owner = ObjectId(5);
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(TargetFilter::StackSpell);

        // Event: trigger_owner becomes the target of an activated ability
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: ability_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(!match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    /// Build a stack `TriggeredAbility` carrying an optional keyword `ability_tag`,
    /// mirroring how a synthesized Backup ETB ability reaches the stack.
    fn setup_with_tagged_triggered_ability(tag: Option<AbilityTag>) -> (GameState, ObjectId) {
        let mut state = setup();
        let ability_id = ObjectId(60);
        let mut ability = ResolvedAbility::new(
            crate::types::ability::Effect::PutCounter {
                counter_type: crate::types::counter::CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: crate::types::ability::TargetFilter::Typed(TypedFilter::creature()),
            },
            vec![],
            ObjectId(10),
            PlayerId(1),
        );
        ability.context.ability_tag = tag;
        state.stack.push_back(StackEntry {
            id: ability_id,
            source_id: ObjectId(10),
            controller: PlayerId(1),
            kind: StackEntryKind::TriggeredAbility {
                source_id: ObjectId(10),
                ability: Box::new(ability),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });
        (state, ability_id)
    }

    #[test]
    fn becomes_target_backup_ability_matches_tagged_source() {
        // CR 702.165a: a `BecomesTarget` trigger whose `valid_source` filters on
        // `AbilityTag::Backup` matches when the targeting stack ability carries
        // that tag (Huge Truck targeted by a backup ability).
        let (state, ability_id) = setup_with_tagged_triggered_ability(Some(AbilityTag::Backup));
        let trigger_owner = ObjectId(5);
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(TargetFilter::StackAbility {
            controller: None,
            tag: Some(AbilityTag::Backup),
            kind: None,
        });
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: ability_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_backup_ability_rejects_untagged_source() {
        // CR 702.165a: an untagged stack ability (a plain triggered/activated
        // ability) is NOT a backup ability and must not fire the trigger.
        let (state, ability_id) = setup_with_tagged_triggered_ability(None);
        let trigger_owner = ObjectId(5);
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(TargetFilter::StackAbility {
            controller: None,
            tag: Some(AbilityTag::Backup),
            kind: None,
        });
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: ability_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(!match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_no_source_filter_matches_ability() {
        let (state, ability_id) = setup_with_ability_on_stack();
        let trigger_owner = ObjectId(5);
        let trigger = make_trigger(TriggerMode::BecomesTarget);
        // valid_source = None means "spell or ability"

        // Event: trigger_owner becomes the target of an activated ability — should still fire
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: ability_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_opponent_controls_matches_opponent_spell() {
        // CR 115.1: "an opponent controls" must accept a spell controlled by an
        // opponent of the permanent's controller.
        let (mut state, spell_id) = setup_with_spell_on_stack(false); // spell controlled by PlayerId(0)
        let trigger_owner = create_object(
            &mut state,
            CardId(7),
            PlayerId(1),
            "Opponent-Scoped Observer".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(stack_source_filter(ControllerRef::Opponent));
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_opponent_controls_rejects_own_spell() {
        // CR 115.1: "an opponent controls" must reject a spell controlled by the
        // permanent's own controller.
        let (mut state, spell_id) = setup_with_spell_on_stack(false); // spell controlled by PlayerId(0)
        let trigger_owner = create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Opponent-Scoped Observer".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(stack_source_filter(ControllerRef::Opponent));
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(!match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_you_control_matches_own_spell() {
        // Valiant (#1378): "you control" must accept a spell you control.
        let (mut state, spell_id) = setup_with_spell_on_stack(false); // spell controlled by PlayerId(0)
        let trigger_owner = create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Heartfire Hero".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(stack_source_filter(ControllerRef::You));
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_you_control_rejects_opponent_spell() {
        // Valiant (#1378): "you control" must reject an opponent's spell — the
        // exact reported bug (trigger fired when the opponent targeted it).
        let (mut state, spell_id) = setup_with_spell_on_stack(false); // spell controlled by PlayerId(0)
        let trigger_owner = create_object(
            &mut state,
            CardId(7),
            PlayerId(1),
            "Heartfire Hero".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(stack_source_filter(ControllerRef::You));
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(!match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_you_control_matches_own_ability() {
        // CR 115.1: "a spell or ability you control" also covers abilities.
        let (mut state, ability_id) = setup_with_ability_on_stack(); // ability controlled by PlayerId(1)
        let trigger_owner = create_object(
            &mut state,
            CardId(7),
            PlayerId(1),
            "Heartfire Hero".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(stack_source_filter(ControllerRef::You));
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: ability_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_you_control_rejects_opponent_ability() {
        // CR 115.1: an opponent's ability must not fire the "you control" trigger.
        let (mut state, ability_id) = setup_with_ability_on_stack(); // ability controlled by PlayerId(1)
        let trigger_owner = create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Heartfire Hero".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(stack_source_filter(ControllerRef::You));
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: ability_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(!match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_player_matches_valid_target_controller() {
        let (mut state, spell_id) = setup_with_spell_on_stack(false);
        let trigger_owner = create_object(
            &mut state,
            CardId(200),
            PlayerId(0),
            "Player Target Observer".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_target = Some(TargetFilter::Controller);
        trigger.valid_source = Some(TargetFilter::StackSpell);

        let event = GameEvent::BecomesTarget {
            target: TargetRef::Player(PlayerId(0)),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };

        assert!(match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_player_rejects_wrong_player() {
        let (mut state, spell_id) = setup_with_spell_on_stack(false);
        let trigger_owner = create_object(
            &mut state,
            CardId(200),
            PlayerId(0),
            "Player Target Observer".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_target = Some(TargetFilter::Controller);
        trigger.valid_source = Some(TargetFilter::StackSpell);

        let event = GameEvent::BecomesTarget {
            target: TargetRef::Player(PlayerId(1)),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };

        assert!(!match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_player_rejects_object_subject_shape() {
        let (mut state, spell_id) = setup_with_spell_on_stack(false);
        let trigger_owner = create_object(
            &mut state,
            CardId(200),
            PlayerId(0),
            "Player Target Observer".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_card = Some(TargetFilter::SelfRef);
        trigger.valid_source = Some(TargetFilter::StackSpell);

        let event = GameEvent::BecomesTarget {
            target: TargetRef::Player(PlayerId(0)),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };

        assert!(!match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    /// Build Loki, God of Mischief's runtime trigger shape: ability-only,
    /// you-controlled source; SUBJECT player leaf in `valid_subject_player`
    /// (distinct from the effect-target `valid_target`); battlefield-scoped
    /// permanent leaf in `valid_card`.
    fn loki_trigger() -> TriggerDefinition {
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_subject_player = Some(TargetFilter::Player);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Permanent).properties(vec![FilterProp::InZone {
                zone: Zone::Battlefield,
            }]),
        ));
        trigger.valid_source = Some(TargetFilter::StackAbility {
            controller: Some(ControllerRef::You),
            tag: None,
            kind: None,
        });
        trigger
    }

    /// §8.a POSITIVE — an ability you control targeting a battlefield permanent OR
    /// a player both fire Loki's mixed-subject trigger.
    /// CR 115.1 + CR 603.2e: the object and player axes are independent. The
    /// player-target assertion FLIPS to a failure on the unpatched matcher (the old
    /// Player arm required `valid_card.is_none()`, silently dropping Loki's player
    /// half) — this is the discriminating assertion for the matcher fix.
    #[test]
    fn becomes_target_loki_fires_on_both_permanent_and_player() {
        let (mut state, ability_id) = setup_with_ability_on_stack(); // ability controlled by PlayerId(1)
                                                                     // Loki (trigger owner) and a battlefield creature, both controlled by the
                                                                     // ability's controller (PlayerId(1)) so the "you control" source matches.
        let loki = create_object(
            &mut state,
            CardId(7),
            PlayerId(1),
            "Loki, God of Mischief".to_string(),
            Zone::Battlefield,
        );
        let permanent = create_object(
            &mut state,
            CardId(8),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        if let Some(obj) = state.objects.get_mut(&permanent) {
            obj.card_types.core_types.push(CoreType::Creature);
        }
        let trigger = loki_trigger();

        // Permanent target → matches via valid_card.
        let obj_event = GameEvent::BecomesTarget {
            target: TargetRef::Object(permanent),
            source_id: ability_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(
            match_becomes_target(
                &obj_event,
                &trigger,
                &test_trigger_source_context(&state, loki),
                &state
            ),
            "an ability you control targeting a battlefield permanent must fire Loki"
        );

        // Player target → matches via valid_target (the relaxed Player arm). On the
        // unpatched matcher this returns false because valid_card.is_some().
        let player_event = GameEvent::BecomesTarget {
            target: TargetRef::Player(PlayerId(1)),
            source_id: ability_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(
            match_becomes_target(
                &player_event,
                &trigger,
                &test_trigger_source_context(&state, loki),
                &state
            ),
            "an ability you control targeting a player must fire Loki via the relaxed Player arm"
        );
    }

    /// §8.c.1 NEGATIVE — source is a SPELL, not an ability. Loki's
    /// `valid_source = StackAbility{..}` rejects a stack spell (CR 115.1a).
    /// Discrimination: had the parser reused the spell-or-ability `Or` source, the
    /// spell would match and this would wrongly return true.
    #[test]
    fn becomes_target_loki_rejects_spell_source() {
        let (mut state, spell_id) = setup_with_spell_on_stack(false); // instant spell, controller PlayerId(0)
        let loki = create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Loki, God of Mischief".to_string(),
            Zone::Battlefield,
        );
        let permanent = create_object(
            &mut state,
            CardId(8),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        if let Some(obj) = state.objects.get_mut(&permanent) {
            obj.card_types.core_types.push(CoreType::Creature);
        }
        let trigger = loki_trigger();
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(permanent),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(
            !match_becomes_target(
                &event,
                &trigger,
                &test_trigger_source_context(&state, loki),
                &state
            ),
            "a spell source must NOT fire Loki's ability-only trigger"
        );
    }

    /// §8.c.2 NEGATIVE — ability you do NOT control. The controller axis
    /// (`StackAbility{controller: Some(You)}`) rejects an opponent's ability.
    /// Discrimination: dropping the controller from the filter makes this pass.
    #[test]
    fn becomes_target_loki_rejects_opponent_controlled_ability() {
        let (mut state, ability_id) = setup_with_ability_on_stack(); // ability controlled by PlayerId(1)
                                                                     // Loki is controlled by PlayerId(0); the targeting ability by PlayerId(1).
        let loki = create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Loki, God of Mischief".to_string(),
            Zone::Battlefield,
        );
        let permanent = create_object(
            &mut state,
            CardId(8),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        if let Some(obj) = state.objects.get_mut(&permanent) {
            obj.card_types.core_types.push(CoreType::Creature);
        }
        let trigger = loki_trigger();
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(permanent),
            source_id: ability_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(
            !match_becomes_target(
                &event,
                &trigger,
                &test_trigger_source_context(&state, loki),
                &state
            ),
            "an opponent-controlled ability must NOT fire Loki's you-controlled trigger"
        );
    }

    /// §8.c.3 NEGATIVE — targeted card is in a GRAVEYARD, not on the battlefield.
    /// CR 110.1: a permanent exists only on the battlefield, so the battlefield zone
    /// gate on the permanent leaf rejects a targeted graveyard creature card.
    /// Discrimination: remove the `InZone{Battlefield}` prop and this passes — this
    /// is the test that justifies the §3c battlefield gate.
    #[test]
    fn becomes_target_loki_rejects_graveyard_card_target() {
        let (mut state, ability_id) = setup_with_ability_on_stack(); // ability controlled by PlayerId(1)
        let loki = create_object(
            &mut state,
            CardId(7),
            PlayerId(1),
            "Loki, God of Mischief".to_string(),
            Zone::Battlefield,
        );
        // A creature CARD in the graveyard — also a TargetRef::Object with a
        // creature core type, but NOT a permanent (CR 110.1).
        let graveyard_card = create_object(
            &mut state,
            CardId(9),
            PlayerId(1),
            "Dead Bear".to_string(),
            Zone::Graveyard,
        );
        if let Some(obj) = state.objects.get_mut(&graveyard_card) {
            obj.card_types.core_types.push(CoreType::Creature);
        }
        let trigger = loki_trigger();
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(graveyard_card),
            source_id: ability_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(
            !match_becomes_target(
                &event,
                &trigger,
                &test_trigger_source_context(&state, loki),
                &state
            ),
            "a targeted graveyard creature card is not a permanent and must NOT fire Loki"
        );
    }

    /// REGRESSION FENCE (BLOCKER) — an OBJECT-subject becomes-target trigger whose
    /// EFFECT targets a player (Venerated Rotpriest: "Whenever a creature you control
    /// becomes the target of a spell, target opponent gets a poison counter") must
    /// NOT fire when a PLAYER becomes the target. The effect's "target opponent"
    /// populates `valid_target = Player`, but the SUBJECT is object-only, so
    /// `valid_subject_player` is None and the player arm must stay silent.
    ///
    /// Discrimination: this is exactly the over-fire the reviewer reproduced. If the
    /// matcher's Player arm read `valid_target` (the effect slot) instead of
    /// `valid_subject_player`, Rotpriest would over-fire on any player targeted by
    /// any spell and this assertion would flip to a panic.
    #[test]
    fn becomes_target_object_subject_with_player_targeting_effect_does_not_fire_on_player() {
        let (mut state, spell_id) = setup_with_spell_on_stack(false); // spell, controller PlayerId(0)
        let rotpriest = create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Venerated Rotpriest".to_string(),
            Zone::Battlefield,
        );
        // Rotpriest's parsed shape: object SUBJECT in valid_card, player EFFECT-target
        // in valid_target, and NO valid_subject_player.
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Creature).controller(ControllerRef::You),
        ));
        trigger.valid_target = Some(TargetFilter::Player); // effect "target opponent"
        trigger.valid_source = Some(TargetFilter::StackSpell);
        assert!(trigger.valid_subject_player.is_none());

        let event = GameEvent::BecomesTarget {
            target: TargetRef::Player(PlayerId(1)),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(
            !match_becomes_target(&event, &trigger, &test_trigger_source_context(&state, rotpriest), &state),
            "an object-subject trigger whose EFFECT targets a player must NOT fire when a PLAYER is targeted"
        );
    }

    #[test]
    fn becomes_target_aura_spell_filter_matches_aura_spell() {
        let (state, spell_id) = setup_with_spell_on_stack(true);
        let trigger_owner = ObjectId(5);
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(aura_stack_spell_filter());

        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_aura_spell_filter_rejects_non_aura_spell() {
        let (state, spell_id) = setup_with_spell_on_stack(false);
        let trigger_owner = ObjectId(5);
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(aura_stack_spell_filter());

        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(!match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_aura_spell_filter_rejects_ability_source() {
        let (state, ability_id) = setup_with_ability_on_stack();
        let trigger_owner = ObjectId(5);
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(aura_stack_spell_filter());

        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: ability_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(!match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_instant_or_sorcery_filter_matches_instant_spell() {
        let (state, spell_id) = setup_with_spell_on_stack(false);
        let trigger_owner = ObjectId(5);
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(instant_or_sorcery_stack_spell_filter());

        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_instant_or_sorcery_filter_matches_sorcery_spell() {
        let (state, spell_id) = setup_with_sorcery_on_stack();
        let trigger_owner = ObjectId(5);
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(instant_or_sorcery_stack_spell_filter());

        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_instant_or_sorcery_filter_rejects_aura_spell() {
        let (state, spell_id) = setup_with_spell_on_stack(true);
        let trigger_owner = ObjectId(5);
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(instant_or_sorcery_stack_spell_filter());

        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(!match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_instant_or_sorcery_filter_rejects_ability_source() {
        let (state, ability_id) = setup_with_ability_on_stack();
        let trigger_owner = ObjectId(5);
        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_source = Some(instant_or_sorcery_stack_spell_filter());

        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: ability_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(!match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_pawpatch_recruit_pattern_rejects_own_ability() {
        // Pawpatch Recruit pattern: "whenever a creature you control becomes the target
        // of a spell or ability an opponent controls"
        // This test combines both valid_card (creature you control) and valid_source
        // (opponent controls) filters — the exact pattern from bug #1569.
        let (mut state, ability_id) = setup_with_ability_on_stack(); // ability controlled by PlayerId(1)
        let trigger_owner = create_object(
            &mut state,
            CardId(7),
            PlayerId(1),
            "Pawpatch Recruit".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&trigger_owner)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        // "a creature you control" → valid_card with ControllerRef::You
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        // "an opponent controls" → valid_source with ControllerRef::Opponent
        trigger.valid_source = Some(stack_source_filter(ControllerRef::Opponent));

        // Event: trigger_owner (controlled by PlayerId(1)) becomes target of ability_id (also controlled by PlayerId(1))
        // This should NOT fire because the ability is controlled by the same player
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: ability_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(!match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_pawpatch_recruit_pattern_matches_opponent_ability() {
        // Pawpatch Recruit pattern: should fire when opponent controls the targeting ability
        let (mut state, ability_id) = setup_with_ability_on_stack(); // ability controlled by PlayerId(1)
        let trigger_owner = create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Pawpatch Recruit".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&trigger_owner)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        // "a creature you control" → valid_card with ControllerRef::You
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        // "an opponent controls" → valid_source with ControllerRef::Opponent
        trigger.valid_source = Some(stack_source_filter(ControllerRef::Opponent));

        // Event: trigger_owner (controlled by PlayerId(0)) becomes target of ability_id (controlled by PlayerId(1))
        // This SHOULD fire because the ability is controlled by an opponent
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: ability_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        assert!(match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_stack_entry_lookup_uses_entry_id_notsource_id() {
        // Test that the stack entry lookup in match_becomes_target uses entry.id
        // not entry.source_id to find the targeting source. This is critical for
        // planeswalker abilities where the source_id might match multiple entries.
        let (mut state, ability_id) = setup_with_ability_on_stack(); // ability controlled by PlayerId(1)
        let trigger_owner = create_object(
            &mut state,
            CardId(7),
            PlayerId(1),
            "Pawpatch Recruit".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&trigger_owner)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Add a second stack entry with the same source_id but different controller
        let other_entry_id = ObjectId(61);
        state.stack.push_back(StackEntry {
            id: other_entry_id,
            source_id: ObjectId(10), // Same source_id as the ability
            controller: PlayerId(0), // Different controller
            kind: StackEntryKind::ActivatedAbility {
                source_id: ObjectId(10),
                ability: Box::new(ResolvedAbility::new(
                    crate::types::ability::Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: crate::types::ability::TargetFilter::Controller,
                    },
                    vec![],
                    ObjectId(10),
                    PlayerId(0),
                )),
            },
        });

        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        trigger.valid_source = Some(stack_source_filter(ControllerRef::Opponent));

        // Event with source_id = ability_id (the entry.id)
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: ability_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        // Should NOT fire because the ability (entry.id = ability_id) is controlled by PlayerId(1)
        // The other entry with different controller should not be considered
        assert!(!match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_event_usessource_id_not_entry_id() {
        // Test that when the BecomesTarget event uses source_id (not entry.id),
        // the lookup correctly finds the entry via entry.source_id.
        // This simulates the planeswalker ability flow where emit_targeting_events
        // is called with pw_id (source_id) before the stack entry is pushed.
        let mut state = setup();
        let pw_id = ObjectId(10);
        let trigger_owner = create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Pawpatch Recruit".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&trigger_owner)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Simulate the stack entry that will be pushed after emit_targeting_events
        let entry_id = ObjectId(60);
        state.stack.push_back(StackEntry {
            id: entry_id,
            source_id: pw_id,        // The planeswalker object id
            controller: PlayerId(0), // Same player as trigger owner
            kind: StackEntryKind::ActivatedAbility {
                source_id: pw_id,
                ability: Box::new(ResolvedAbility::new(
                    crate::types::ability::Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: crate::types::ability::TargetFilter::Controller,
                    },
                    vec![],
                    pw_id,
                    PlayerId(0),
                )),
            },
        });

        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        trigger.valid_source = Some(stack_source_filter(ControllerRef::Opponent));

        // Event with source_id = pw_id (the planeswalker object id, not the entry id)
        // This is what happens in planeswalker.rs line 278
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: pw_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        // Should NOT fire because the ability (entry.source_id = pw_id) is controlled by PlayerId(0)
        // The trigger requires opponent control
        assert!(!match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    #[test]
    fn becomes_target_triggered_ability_same_controller_rejects() {
        // Test that a triggered ability controlled by the same player as the trigger
        // does NOT fire the Pawpatch Recruit trigger. This simulates the bug scenario:
        // Innkeeper's Talent (triggered ability) targets Ouroboroid, both controlled by the same player.
        let mut state = setup();
        let innkeepers_talent_id = ObjectId(10);
        let trigger_owner = create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Pawpatch Recruit".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&trigger_owner)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Simulate a triggered ability currently resolving (like Innkeeper's Talent)
        let entry_id = ObjectId(60);
        state.resolving_stack_entry = Some(StackEntry {
            id: entry_id,
            source_id: innkeepers_talent_id,
            controller: PlayerId(0), // Same player as trigger owner
            kind: StackEntryKind::TriggeredAbility {
                source_id: innkeepers_talent_id,
                ability: Box::new(ResolvedAbility::new(
                    crate::types::ability::Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: crate::types::ability::TargetFilter::Controller,
                    },
                    vec![],
                    innkeepers_talent_id,
                    PlayerId(0),
                )),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: "Innkeeper's Talent".to_string(),
                subject_match_count: Some(0),
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });

        let mut trigger = make_trigger(TriggerMode::BecomesTarget);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        trigger.valid_source = Some(stack_source_filter(ControllerRef::Opponent));

        // Event with source_id = innkeepers_talent_id (the source object id, not the entry id)
        // This is what happens when a triggered ability emits BecomesTarget events
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(trigger_owner),
            source_id: innkeepers_talent_id,
            source_controller: PlayerId(0),
            targeter: None,
        };
        // Should NOT fire because the triggered ability is controlled by PlayerId(0)
        // The trigger requires opponent control
        assert!(!match_becomes_target(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_owner),
            &state
        ));
    }

    // ── Work Item 3: DamageKindFilter ─────────────────────────────

    #[test]
    fn damage_kind_any_passes_both() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::DamageDone);

        for is_combat in [true, false] {
            let event = GameEvent::DamageDealt {
                damage_batch_id: Default::default(),
                source_id: ObjectId(1),
                target: TargetRef::Player(PlayerId(0)),
                amount: 3,
                is_combat,
                excess: 0,
                source_incarnation: None,
                target_incarnation: None,
            };
            assert!(match_damage_done(
                &event,
                &trigger,
                &test_trigger_source_context(&state, ObjectId(1)),
                &state
            ));
        }
    }

    #[test]
    fn damage_kind_combat_only_rejects_noncombat() {
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.damage_kind = DamageKindFilter::CombatOnly;

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(1),
            target: TargetRef::Player(PlayerId(0)),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(!match_damage_done(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn damage_kind_noncombat_only_rejects_combat() {
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.damage_kind = DamageKindFilter::NoncombatOnly;

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(1),
            target: TargetRef::Player(PlayerId(0)),
            amount: 3,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(!match_damage_done(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn damage_kind_noncombat_only_accepts_noncombat() {
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.damage_kind = DamageKindFilter::NoncombatOnly;

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(1),
            target: TargetRef::Player(PlayerId(0)),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(match_damage_done(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn damage_received_noncombat_only_rejects_combat() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Damage Receiver".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::DamageReceived);
        trigger.damage_kind = DamageKindFilter::NoncombatOnly;
        trigger.valid_target = Some(TargetFilter::Controller);

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(99),
            target: TargetRef::Player(PlayerId(0)),
            amount: 3,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };

        assert!(!match_damage_received(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn damage_received_noncombat_only_accepts_noncombat() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Damage Receiver".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::DamageReceived);
        trigger.damage_kind = DamageKindFilter::NoncombatOnly;
        trigger.valid_target = Some(TargetFilter::Controller);

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(99),
            target: TargetRef::Player(PlayerId(0)),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };

        assert!(match_damage_received(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn damage_done_valid_target_opponent_rejects_self() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            String::new(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.damage_kind = DamageKindFilter::NoncombatOnly;
        trigger.valid_target = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::Opponent),
        ));

        // Damage to controller (self) — should NOT match
        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id,
            target: TargetRef::Player(PlayerId(0)),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(!match_damage_done(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        // Damage to opponent — should match
        let event_opp = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id,
            target: TargetRef::Player(PlayerId(1)),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(match_damage_done(
            &event_opp,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    /// CR 120.3 + CR 102.2: "deals combat damage to an opponent" names a *player*
    /// recipient. A controller-only `Typed` opponent scope must reject combat
    /// damage dealt to an *object* an opponent controls (their creature /
    /// planeswalker) — otherwise Coastal Piracy ("Whenever a creature you control
    /// deals combat damage to an opponent, you may draw a card") mis-fires on
    /// blocked combat damage, spawning spurious same-controller triggers.
    #[test]
    fn damage_done_opponent_player_scope_rejects_object_recipient() {
        let mut state = setup();
        // Source: a creature PlayerId(0) controls (the Coastal Piracy attacker).
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            String::new(),
            Zone::Battlefield,
        );
        // Opponent's creature — a valid combat-damage *object* recipient.
        let opp_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Creature".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.damage_kind = DamageKindFilter::CombatOnly;
        trigger.valid_target = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::Opponent),
        ));

        // Combat damage to the opponent's creature — must NOT match.
        let to_object = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id,
            target: TargetRef::Object(opp_creature),
            amount: 4,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            !match_damage_done(
                &to_object,
                &trigger,
                &test_trigger_source_context(&state, source_id),
                &state
            ),
            "combat damage to an opponent's creature is not 'damage to an opponent'"
        );

        // Combat damage to the opponent *player* — must still match.
        let to_player = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id,
            target: TargetRef::Player(PlayerId(1)),
            amount: 4,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            match_damage_done(
                &to_player,
                &trigger,
                &test_trigger_source_context(&state, source_id),
                &state
            ),
            "combat damage to the opponent player must still fire the trigger"
        );
    }

    // ── damage_amount threshold (CR 603.2 + CR 120.1) ─────────────
    //
    // Building-block tests: the matcher must apply the optional
    // `(Comparator, threshold)` filter to the `DamageDealt` event's `amount`
    // independently of the source/target/damage-kind axes. Exercises the
    // common `GE` comparator (covers Dragonborn Champion's "5 or more" form)
    // plus the orthogonal `EQ` comparator to prove the field is a true
    // comparator slot, not a hard-coded GE check.
    #[test]
    fn damage_amount_ge_threshold_rejects_below() {
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.damage_amount = Some(DamageAmountThreshold {
            comparator: Comparator::GE,
            threshold: 5,
            scope: DamageAmountScope::PerSource,
        });

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(1),
            target: TargetRef::Player(PlayerId(0)),
            amount: 4,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(!match_damage_done(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn damage_amount_ge_threshold_accepts_at_or_above() {
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.damage_amount = Some(DamageAmountThreshold {
            comparator: Comparator::GE,
            threshold: 5,
            scope: DamageAmountScope::PerSource,
        });

        for amount in [5, 7, 100] {
            let event = GameEvent::DamageDealt {
                damage_batch_id: Default::default(),
                source_id: ObjectId(1),
                target: TargetRef::Player(PlayerId(0)),
                amount,
                is_combat: false,
                excess: 0,
                source_incarnation: None,
                target_incarnation: None,
            };
            assert!(
                match_damage_done(
                    &event,
                    &trigger,
                    &test_trigger_source_context(&state, ObjectId(1)),
                    &state
                ),
                "expected amount={amount} to satisfy GE 5"
            );
        }
    }

    #[test]
    fn damage_amount_none_passes_any_amount() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::DamageDone);
        assert_eq!(trigger.damage_amount, None);

        for amount in [0, 1, 99] {
            let event = GameEvent::DamageDealt {
                damage_batch_id: Default::default(),
                source_id: ObjectId(1),
                target: TargetRef::Player(PlayerId(0)),
                amount,
                is_combat: false,
                excess: 0,
                source_incarnation: None,
                target_incarnation: None,
            };
            assert!(match_damage_done(
                &event,
                &trigger,
                &test_trigger_source_context(&state, ObjectId(1)),
                &state
            ));
        }
    }

    // CR 603.2 + CR 120.1: `match_damage_received` must apply the same
    // `damage_amount` threshold as `match_damage_done` so the field's
    // semantics is uniform across damage-event matchers. Without this gate, a
    // future "Whenever ~ is dealt N or more damage" trigger would silently
    // drop its threshold.
    #[test]
    fn damage_received_amount_ge_threshold_rejects_below_and_accepts_at_or_above() {
        let mut state = setup();
        // The DamageReceived matcher checks the *target* against `source_id`,
        // so the trigger's source object must equal the damage target.
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            String::new(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::DamageReceived);
        trigger.damage_amount = Some(DamageAmountThreshold {
            comparator: Comparator::GE,
            threshold: 3,
            scope: DamageAmountScope::PerSource,
        });

        for (amount, expect) in [(2u32, false), (3, true), (10, true)] {
            let event = GameEvent::DamageDealt {
                damage_batch_id: Default::default(),
                source_id: ObjectId(99),
                target: TargetRef::Object(source_id),
                amount,
                is_combat: false,
                excess: 0,
                source_incarnation: None,
                target_incarnation: None,
            };
            assert_eq!(
                match_damage_received(
                    &event,
                    &trigger,
                    &test_trigger_source_context(&state, source_id),
                    &state
                ),
                expect,
                "amount={amount} GE 3"
            );
        }
    }

    /// V15 — CR 603.2 + CR 120.1: `match_damage_received` stays STRICTLY
    /// per-event even for a `WholeEvent` threshold. The whole-event relaxation
    /// lives only in `game/triggers.rs`, which is the sole seam holding the
    /// simultaneous batch to sum. Every other registry consumer — notably
    /// `delayed_trigger_event_with_index`, which calls the matcher per event
    /// with no fold available — must keep seeing the threshold honored rather
    /// than silently dropped.
    ///
    /// Revert-failing: make the matcher's threshold arm return `true` for
    /// `DamageAmountScope::WholeEvent` (deferring the check to the fold) and
    /// the 2-damage case returns `true`.
    #[test]
    fn match_damage_received_whole_event_threshold_stays_per_event() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Innocent Bystander".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::DamageReceived);
        trigger.valid_card = Some(TargetFilter::SelfRef);
        trigger.damage_amount = Some(DamageAmountThreshold {
            comparator: Comparator::GE,
            threshold: 3,
            scope: DamageAmountScope::WholeEvent,
        });

        // (2, false) is the assertion under test; (3, true) is its paired
        // positive — without it, `false` could come from any unrelated filter
        // failing and the negative would be vacuous.
        for (amount, expect) in [(2u32, false), (3, true)] {
            let event = GameEvent::DamageDealt {
                damage_batch_id: Default::default(),
                source_id: ObjectId(99),
                target: TargetRef::Object(source_id),
                amount,
                is_combat: true,
                excess: 0,
                source_incarnation: None,
                target_incarnation: None,
            };
            assert_eq!(
                match_damage_received(
                    &event,
                    &trigger,
                    &test_trigger_source_context(&state, source_id),
                    &state
                ),
                expect,
                "WholeEvent threshold must still be evaluated per event: amount={amount} GE 3"
            );
        }
    }

    #[test]
    fn damage_received_object_target_rejects_damage_to_other_objects() {
        let mut state = setup();
        let obliterator = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Phyrexian Obliterator".to_string(),
            Zone::Battlefield,
        );
        let other_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Other Creature".to_string(),
            Zone::Battlefield,
        );
        let damage_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Damage Source".to_string(),
            Zone::Battlefield,
        );
        let trigger = make_trigger(TriggerMode::DamageReceived);

        let unrelated_damage = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: damage_source,
            target: TargetRef::Object(other_creature),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            !match_damage_received(
                &unrelated_damage,
                &trigger,
                &test_trigger_source_context(&state, obliterator),
                &state
            ),
            "Obliterator-style DamageReceived triggers must ignore damage to other objects"
        );

        let self_damage = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: damage_source,
            target: TargetRef::Object(obliterator),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(match_damage_received(
            &self_damage,
            &trigger,
            &test_trigger_source_context(&state, obliterator),
            &state
        ));
    }

    /// CR 120.3 + CR 603.2: Observer triggers ("Whenever a creature is dealt
    /// damage") must fire when a matching object is damaged, not only when the
    /// trigger source itself is damaged (Death Pits of Rath class).
    #[test]
    fn damage_received_creature_observer_matches_damaged_creature() {
        let mut state = setup();
        let death_pits = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Death Pits of Rath".to_string(),
            Zone::Battlefield,
        );
        let victim = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Victim".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&victim)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let damage_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Damage Source".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::DamageReceived);
        trigger.valid_card = Some(TargetFilter::Typed(TypedFilter::creature()));

        let creature_damage = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: damage_source,
            target: TargetRef::Object(victim),
            amount: 2,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            match_damage_received(
                &creature_damage,
                &trigger,
                &test_trigger_source_context(&state, death_pits),
                &state
            ),
            "creature observer triggers must fire when a creature is dealt damage"
        );

        let pits_damage = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: damage_source,
            target: TargetRef::Object(death_pits),
            amount: 1,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            !match_damage_received(
                &pits_damage,
                &trigger,
                &test_trigger_source_context(&state, death_pits),
                &state
            ),
            "creature observer triggers must not fire when the observer itself is damaged"
        );
    }

    /// CR 120.3: Body of Knowledge — SelfRef damage-received triggers must not
    /// fire when another creature is dealt damage (issue #1353).
    #[test]
    fn damage_received_selfref_rejects_unrelated_object_damage() {
        let mut state = setup();
        let body = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Body of Knowledge".to_string(),
            Zone::Battlefield,
        );
        let other = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Other Creature".to_string(),
            Zone::Battlefield,
        );
        let damage_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Damage Source".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::DamageReceived);
        trigger.valid_card = Some(TargetFilter::SelfRef);

        let unrelated = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: damage_source,
            target: TargetRef::Object(other),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            !match_damage_received(
                &unrelated,
                &trigger,
                &test_trigger_source_context(&state, body),
                &state
            ),
            "SelfRef damage-received triggers must ignore damage to other objects"
        );
    }

    /// CR 120.1: match_damage_received fires for player targets when valid_target=Controller
    /// and the opponent's source matches valid_source.
    #[test]
    fn damage_received_player_target_with_opponent_source_filter() {
        let mut state = setup();
        // Trigger source = Farsight Mask (controller = P0)
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Farsight Mask".to_string(),
            Zone::Battlefield,
        );
        // Opponent's source (P1 controls this creature)
        let opp_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Goblin".to_string(),
            Zone::Battlefield,
        );

        let mut trigger = make_trigger(TriggerMode::DamageReceived);
        trigger.valid_target = Some(TargetFilter::Controller); // "deals damage to you"
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::Opponent),
        )); // "a source an opponent controls"

        // Opponent's source (P1) deals damage to you (P0) — fires.
        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: opp_source,
            target: TargetRef::Player(PlayerId(0)),
            amount: 3,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            match_damage_received(
                &event,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "must fire when opponent source deals damage to controller"
        );

        // Your own source (P0) deals damage to you (P0) — must NOT fire (source is not opponent).
        let own_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "OwnCreature".to_string(),
            Zone::Battlefield,
        );
        let event2 = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: own_source,
            target: TargetRef::Player(PlayerId(0)),
            amount: 3,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            !match_damage_received(
                &event2,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "must not fire when own source deals damage"
        );

        // Opponent source deals damage to opponent (P1) — must NOT fire (wrong player).
        let event3 = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: opp_source,
            target: TargetRef::Player(PlayerId(1)),
            amount: 3,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            !match_damage_received(
                &event3,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "must not fire when opponent is damaged, not controller"
        );
    }

    /// GitHub #9637 + CR 120.1 + CR 120.3: Chandra's Phoenix's printed source
    /// qualifier must exclude creature damage at runtime, not only in the AST.
    /// The trigger comes from the verbatim Oracle text through the production
    /// parser, so this test fails if the parser drops the filter OR the matcher
    /// ignores it.
    #[test]
    fn damage_received_chandras_phoenix_excludes_creature_damage() {
        let mut state = setup();
        let phoenix = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Chandra's Phoenix".to_string(),
            Zone::Graveyard,
        );
        let trigger = parse_trigger_line(
            "Whenever an opponent is dealt damage by a red instant or sorcery spell you control or by a red planeswalker you control, return this card from your graveyard to your hand.",
            "Chandra's Phoenix",
        );
        assert_eq!(trigger.mode, TriggerMode::DamageReceived);

        fn typed_source(
            state: &mut GameState,
            card_id: CardId,
            owner: PlayerId,
            name: &str,
            zone: Zone,
            core_type: CoreType,
        ) -> ObjectId {
            let id = create_object(state, card_id, owner, name.to_string(), zone);
            let obj = state.objects.get_mut(&id).expect("created source object");
            obj.card_types.core_types.push(core_type);
            obj.color.push(crate::types::mana::ManaColor::Red);
            obj.controller = owner;
            id
        }

        let red_creature = typed_source(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Red Creature",
            Zone::Battlefield,
            CoreType::Creature,
        );
        let red_instant = typed_source(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Lightning Bolt",
            Zone::Stack,
            CoreType::Instant,
        );
        let red_planeswalker = typed_source(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Chandra, Torch of Defiance",
            Zone::Battlefield,
            CoreType::Planeswalker,
        );
        let opponent_red_sorcery = typed_source(
            &mut state,
            CardId(5),
            PlayerId(1),
            "Pyroclasm",
            Zone::Stack,
            CoreType::Sorcery,
        );

        let fires = |source_id: ObjectId| {
            let event = GameEvent::DamageDealt {
                damage_batch_id: Default::default(),
                source_id,
                target: TargetRef::Player(PlayerId(1)),
                amount: 3,
                is_combat: false,
                excess: 0,
                source_incarnation: None,
                target_incarnation: None,
            };
            match_damage_received(
                &event,
                &trigger,
                &test_trigger_source_context(&state, phoenix),
                &state,
            )
        };

        assert!(
            fires(red_instant),
            "a red instant you control must satisfy the printed qualifier"
        );
        assert!(
            fires(red_planeswalker),
            "a red planeswalker you control must satisfy the printed qualifier"
        );
        assert!(
            !fires(red_creature),
            "a red creature must NOT satisfy 'a red instant or sorcery spell you control or … a red planeswalker you control'"
        );
        assert!(
            !fires(opponent_red_sorcery),
            "an opponent's red sorcery must NOT satisfy 'you control'"
        );
    }

    /// Deals `amount` damage from a fresh P0 object to P1 through the damage
    /// record shape the damage pipeline writes, then moves the source to
    /// `departs_to` (CR 400.7: a new object) and gives the new object
    /// `later_types` / `later_colors`, as an Adventure restored to its
    /// creature card would be (CR 716.4). Returns the source and the
    /// incarnation it dealt the damage as.
    fn damage_then_depart(
        state: &mut GameState,
        card_id: CardId,
        dealt_as: (Zone, CoreType, crate::types::mana::ManaColor),
        is_combat: bool,
        departs_to: Zone,
        later: (CoreType, crate::types::mana::ManaColor),
    ) -> (ObjectId, u64) {
        let (dealt_zone, dealt_type, dealt_color) = dealt_as;
        let source = create_object(
            state,
            card_id,
            PlayerId(0),
            "Damage Source".to_string(),
            dealt_zone,
        );
        let incarnation = state.objects[&source].incarnation;
        state
            .damage_dealt_this_turn
            .push_back(crate::types::game_state::DamageRecord {
                source_id: source,
                source_controller: PlayerId(0),
                target: TargetRef::Player(PlayerId(1)),
                target_controller: PlayerId(1),
                source_incarnation: Some(incarnation),
                amount: 2,
                is_combat,
                source_core_types: vec![dealt_type],
                source_colors: vec![dealt_color],
                source_controller_snapshot: PlayerId(0),
                source_owner: PlayerId(0),
                source_zone: dealt_zone,
                ..Default::default()
            });
        crate::game::zones::move_to_zone(state, source, departs_to, &mut Vec::new());
        let obj = state.objects.get_mut(&source).expect("moved source");
        assert_ne!(obj.incarnation, incarnation, "CR 400.7: a new object");
        obj.card_types.core_types = vec![later.0];
        obj.color = vec![later.1];
        (source, incarnation)
    }

    /// GitHub #9637 + CR 603.2 + CR 400.7: every damage-trigger matcher reads
    /// a damage source that has since become a new object from the damage
    /// record written when it dealt the damage, not from the object it became.
    /// Each matcher path is exercised with a source whose damage-time snapshot
    /// satisfies the qualifier while its later object does not (must fire),
    /// and the reverse (must not fire).
    #[test]
    fn damage_source_qualifier_reads_departed_source_at_damage_time() {
        use crate::types::mana::ManaColor;

        let mut state = setup();
        let watcher = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Watcher".to_string(),
            Zone::Battlefield,
        );
        // "a red instant or sorcery spell you control" (Chandra's Phoenix leg).
        let red_spell = TargetFilter::Typed(
            TypedFilter::new(TypeFilter::AnyOf(vec![
                TypeFilter::Instant,
                TypeFilter::Sorcery,
            ]))
            .controller(ControllerRef::You)
            .properties(vec![FilterProp::HasColor {
                color: ManaColor::Red,
            }]),
        );
        // "a red creature you control".
        let red_creature = TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::You)
                .properties(vec![FilterProp::HasColor {
                    color: ManaColor::Red,
                }]),
        );

        // A red instant that resolved into exile as a blue creature card, and
        // a blue creature spell that became a red instant card afterwards.
        let (instant_then_creature, instant_inc) = damage_then_depart(
            &mut state,
            CardId(2),
            (Zone::Stack, CoreType::Instant, ManaColor::Red),
            false,
            Zone::Exile,
            (CoreType::Creature, ManaColor::Blue),
        );
        let (creature_then_instant, creature_inc) = damage_then_depart(
            &mut state,
            CardId(3),
            (Zone::Stack, CoreType::Creature, ManaColor::Blue),
            false,
            Zone::Graveyard,
            (CoreType::Instant, ManaColor::Red),
        );
        let spell_damage = |source: ObjectId, incarnation: u64| GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Player(PlayerId(1)),
            amount: 2,
            is_combat: false,
            excess: 0,
            source_incarnation: Some(incarnation),
            target_incarnation: None,
        };

        let ctx = test_trigger_source_context(&state, watcher);
        let with_source = |mode: TriggerMode, filter: &TargetFilter| {
            let mut trigger = make_trigger(mode);
            trigger.valid_source = Some(filter.clone());
            trigger
        };

        // DamageReceived: "an opponent is dealt damage by <source>".
        let mut received = with_source(TriggerMode::DamageReceived, &red_spell);
        received.valid_target = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::Opponent),
        ));
        // DamageDone: "<source> deals damage".
        let done = with_source(TriggerMode::DamageDone, &red_spell);
        // DamageDoneOnceByController: "one or more <sources> deal damage".
        let batched = with_source(TriggerMode::DamageDoneOnceByController, &red_spell);

        let paths: [(&str, &TriggerDefinition, TriggerMatcher); 3] = [
            ("DamageReceived", &received, match_damage_received),
            ("DamageDone", &done, match_damage_done),
            (
                "DamageDoneOnceByController",
                &batched,
                match_damage_done_once_by_controller,
            ),
        ];
        for (path, trigger, matcher) in paths {
            assert!(
                matcher(
                    &spell_damage(instant_then_creature, instant_inc),
                    trigger,
                    &ctx,
                    &state
                ),
                "{path}: the source was a red instant spell you controlled when it dealt the damage"
            );
            assert!(
                !matcher(
                    &spell_damage(creature_then_instant, creature_inc),
                    trigger,
                    &ctx,
                    &state
                ),
                "{path}: the source was a blue creature spell when it dealt the damage"
            );
        }

        // The aggregate combat-damage event: a red creature that dealt combat
        // damage and then died (its graveyard card is now a blue instant).
        let (dead_attacker, attacker_inc) = damage_then_depart(
            &mut state,
            CardId(4),
            (Zone::Battlefield, CoreType::Creature, ManaColor::Red),
            true,
            Zone::Graveyard,
            (CoreType::Instant, ManaColor::Blue),
        );
        let ctx = test_trigger_source_context(&state, watcher);
        let combat = GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(dead_attacker, 2)],
            total_damage: 2,
            source_incarnations: vec![ObjectIncarnationRef::of(dead_attacker, attacker_inc)],
        };
        let aggregate_done = with_source(TriggerMode::DamageDone, &red_creature);
        assert!(listens_on_aggregate_combat_damage_done(&aggregate_done));
        assert!(
            match_damage_done(&combat, &aggregate_done, &ctx, &state),
            "aggregate DamageDone: the attacker was a red creature you controlled"
        );
        assert!(
            !match_damage_done(
                &combat,
                &with_source(TriggerMode::DamageDone, &red_spell),
                &ctx,
                &state
            ),
            "aggregate DamageDone: the attacker was not an instant or sorcery spell"
        );
        let aggregate_batched = with_source(TriggerMode::DamageDoneOnceByController, &red_creature);
        assert!(
            match_damage_done_once_by_controller(&combat, &aggregate_batched, &ctx, &state),
            "aggregate DamageDoneOnceByController: the attacker was a red creature you controlled"
        );
        assert!(
            !match_damage_done_once_by_controller(
                &combat,
                &with_source(TriggerMode::DamageDoneOnceByController, &red_spell),
                &ctx,
                &state
            ),
            "aggregate DamageDoneOnceByController: the attacker was not a spell"
        );
    }

    /// CR 120.3: Enrage / "~ is dealt damage" — object-scoped triggers must not
    /// fire when the controller takes damage (Vrondiss #1306).
    #[test]
    fn damage_received_object_scoped_rejects_player_damage() {
        let mut state = setup();
        let vrondiss = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Vrondiss, Rage of Ancients".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::DamageReceived);
        trigger.valid_card = Some(TargetFilter::SelfRef);

        let controller_damaged = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(99),
            target: TargetRef::Player(PlayerId(0)),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            !match_damage_received(
                &controller_damaged,
                &trigger,
                &test_trigger_source_context(&state, vrondiss),
                &state
            ),
            "Enrage-style triggers must not fire on controller damage"
        );

        let self_damage = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(99),
            target: TargetRef::Object(vrondiss),
            amount: 1,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            match_damage_received(
                &self_damage,
                &trigger,
                &test_trigger_source_context(&state, vrondiss),
                &state
            ),
            "Enrage-style triggers must fire when the source object is dealt damage"
        );
    }

    /// CR 120.1: "Whenever you're dealt damage" must not fire when the trigger
    /// source object takes damage instead of the controller.
    #[test]
    fn damage_received_player_scoped_rejects_object_damage_to_source() {
        let mut state = setup();
        let stuffy_doll = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Stuffy Doll".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::DamageReceived);
        trigger.valid_target = Some(TargetFilter::Controller);

        let object_damage = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(99),
            target: TargetRef::Object(stuffy_doll),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            !match_damage_received(
                &object_damage,
                &trigger,
                &test_trigger_source_context(&state, stuffy_doll),
                &state
            ),
            "player-scoped damage triggers must not fire on object damage"
        );

        let player_damage = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(99),
            target: TargetRef::Player(PlayerId(0)),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(
            match_damage_received(
                &player_damage,
                &trigger,
                &test_trigger_source_context(&state, stuffy_doll),
                &state
            ),
            "player-scoped damage triggers must fire on controller damage"
        );
    }

    /// CR 120.1: source filters also apply when the damaged target is the
    /// trigger source object, matching the player-target branch.
    #[test]
    fn damage_received_object_target_respects_source_filter() {
        let mut state = setup();
        let target = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Phyrexian Obliterator".to_string(),
            Zone::Battlefield,
        );
        let opp_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Goblin".to_string(),
            Zone::Battlefield,
        );
        let own_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Own Creature".to_string(),
            Zone::Battlefield,
        );

        let mut trigger = make_trigger(TriggerMode::DamageReceived);
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::Opponent),
        ));

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: opp_source,
            target: TargetRef::Object(target),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(match_damage_received(
            &event,
            &trigger,
            &test_trigger_source_context(&state, target),
            &state
        ));

        let own_event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: own_source,
            target: TargetRef::Object(target),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(!match_damage_received(
            &own_event,
            &trigger,
            &test_trigger_source_context(&state, target),
            &state
        ));
    }

    #[test]
    fn damage_amount_eq_threshold_only_matches_exact() {
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::DamageDone);
        trigger.damage_amount = Some(DamageAmountThreshold {
            comparator: Comparator::EQ,
            threshold: 3,
            scope: DamageAmountScope::PerSource,
        });

        for (amount, expect) in [(2, false), (3, true), (4, false)] {
            let event = GameEvent::DamageDealt {
                damage_batch_id: Default::default(),
                source_id: ObjectId(1),
                target: TargetRef::Player(PlayerId(0)),
                amount,
                is_combat: false,
                excess: 0,
                source_incarnation: None,
                target_incarnation: None,
            };
            assert_eq!(
                match_damage_done(
                    &event,
                    &trigger,
                    &test_trigger_source_context(&state, ObjectId(1)),
                    &state
                ),
                expect,
                "amount={amount} EQ 3"
            );
        }
    }

    // ── Work Item 4: Transforms Into Self ─────────────────────────

    #[test]
    fn transformed_self_ref_matches_own_transform() {
        let mut state = setup();
        // Create the object so SelfRef filter can look it up in state.objects
        create_object(
            &mut state,
            CardId(5),
            PlayerId(0),
            "Werewolf".to_string(),
            Zone::Battlefield,
        );
        let obj_id = state.objects.keys().next().copied().unwrap();

        let mut trigger = make_trigger(TriggerMode::Transformed);
        trigger.valid_source = Some(TargetFilter::SelfRef);

        let event = GameEvent::Transformed { object_id: obj_id };
        // Source is the trigger's own permanent — matches when source_id equals object_id
        assert!(match_transformed(
            &event,
            &trigger,
            &test_trigger_source_context(&state, obj_id),
            &state
        ));
        // Different object — does not match
        assert!(!match_transformed(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(99)),
            &state
        ));
    }

    // ── Work Item 5: Tap Opponent's Creature ─────────────────────

    /// P0's trigger source and P1's creature.
    fn tap_board() -> (GameState, ObjectId, ObjectId) {
        let mut state = setup();
        let [trigger_src, creature] = [(1, PlayerId(0)), (2, PlayerId(1))].map(|(card, player)| {
            let id = create_object(
                &mut state,
                CardId(card),
                player,
                format!("Bear {card}"),
                Zone::Battlefield,
            );
            let types = &mut state.objects.get_mut(&id).unwrap().card_types;
            types.core_types.push(CoreType::Creature);
            id
        });
        (state, trigger_src, creature)
    }

    fn tap_by(object_id: ObjectId, player: Option<PlayerId>, cause: Option<ObjectId>) -> GameEvent {
        GameEvent::PermanentTapped {
            object_id,
            player,
            caused_by: cause,
            incarnation: None,
            origin: None,
        }
    }

    /// "Whenever you tap an untapped creature an opponent controls" reads the
    /// recorded player. Each event's cause points at the other player's permanent.
    #[test]
    fn you_tap_trigger_reads_the_tapping_player() {
        let (state, trigger_src, creature) = tap_board();
        let mut trigger = make_trigger(TriggerMode::Taps);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::Opponent),
        ));
        trigger.valid_target = Some(TargetFilter::Controller);
        let context = test_trigger_source_context(&state, trigger_src);

        for (player, cause, expected) in [
            (Some(PlayerId(0)), creature, true),
            (Some(PlayerId(1)), trigger_src, false),
            (None, trigger_src, false),
        ] {
            let event = tap_by(creature, player, Some(cause));
            assert_eq!(
                match_taps(&event, &trigger, &context, &state),
                expected,
                "{player:?}"
            );
        }
        // Your own creature is not an opponent's.
        let event = tap_by(trigger_src, Some(PlayerId(0)), None);
        assert!(!match_taps(&event, &trigger, &context, &state));
    }

    /// "Whenever a creature an opponent controls becomes tapped" names no player.
    #[test]
    fn becomes_tapped_trigger_ignores_the_tapping_player() {
        let (state, trigger_src, creature) = tap_board();
        let mut trigger = make_trigger(TriggerMode::Taps);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::Opponent),
        ));
        let context = test_trigger_source_context(&state, trigger_src);
        for player in [Some(PlayerId(0)), Some(PlayerId(1)), None] {
            let event = tap_by(creature, player, None);
            assert!(match_taps(&event, &trigger, &context, &state), "{player:?}");
        }
    }

    /// Grimoire Thief: "Whenever this creature becomes tapped, exile the top three
    /// cards of target opponent's library face down." `Player` describes the effect's
    /// target, so an event with no recorded player still matches.
    #[test]
    fn becomes_tapped_trigger_with_a_player_target_ignores_the_tapping_player() {
        let (state, trigger_src, _) = tap_board();
        let mut trigger = make_trigger(TriggerMode::Taps);
        trigger.valid_card = Some(TargetFilter::SelfRef);
        trigger.valid_target = Some(TargetFilter::Player);
        let context = test_trigger_source_context(&state, trigger_src);
        let event = tap_by(trigger_src, None, None);
        assert!(match_taps(&event, &trigger, &context, &state));
    }

    #[test]
    fn tap_no_opponent_filter_ignores_caused_by() {
        // "Whenever a creature becomes tapped" (no opponent filter) should
        // fire regardless of who caused the tap.
        let mut state = setup();
        let trigger_src = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Trigger Source".to_string(),
            Zone::Battlefield,
        );
        let any_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        if let Some(obj) = state.objects.get_mut(&any_creature) {
            obj.card_types.core_types.push(CoreType::Creature);
        }

        let mut trigger = make_trigger(TriggerMode::Taps);
        // Creature filter WITHOUT opponent controller restriction
        trigger.valid_card = Some(TargetFilter::Typed(TypedFilter::creature()));

        // Opponent taps their own creature (self-initiated) — should still fire
        let event = GameEvent::PermanentTapped {
            object_id: any_creature,
            player: None,
            caused_by: None,
            incarnation: None,
            origin: None,
        };
        assert!(match_taps(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_src),
            &state
        ));

        // Opponent's creature tapped by opponent's source — should fire
        let opp_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Opp Source".to_string(),
            Zone::Battlefield,
        );
        let event2 = GameEvent::PermanentTapped {
            object_id: any_creature,
            player: None,
            caused_by: Some(opp_source),
            incarnation: None,
            origin: None,
        };
        assert!(match_taps(
            &event2,
            &trigger,
            &test_trigger_source_context(&state, trigger_src),
            &state
        ));
    }

    // ── Work Item 6: Expend ───────────────────────────────────────

    #[test]
    fn expend_threshold_crossing() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            String::new(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::ManaExpend);
        trigger.expend_threshold = Some(4);

        // Spend 2, cumulative=2 → below threshold → no fire
        let event1 = GameEvent::ManaExpended {
            player_id: PlayerId(0),
            amount_spent: 2,
            new_cumulative: 2,
        };
        assert!(!match_mana_expend(
            &event1,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        // Spend 3 more, cumulative=5 → crossed 4 → fire
        let event2 = GameEvent::ManaExpended {
            player_id: PlayerId(0),
            amount_spent: 3,
            new_cumulative: 5,
        };
        assert!(match_mana_expend(
            &event2,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn expend_threshold_exact_crossing() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            String::new(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::ManaExpend);
        trigger.expend_threshold = Some(4);

        // Spend 5 at once, cumulative=5 → crossed 4 from 0 → fire
        let event = GameEvent::ManaExpended {
            player_id: PlayerId(0),
            amount_spent: 5,
            new_cumulative: 5,
        };
        assert!(match_mana_expend(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn expend_already_crossed_no_refire() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            String::new(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::ManaExpend);
        trigger.expend_threshold = Some(4);

        // Already at cumulative 5, spend 2 more → 7. Did NOT cross 4 this time.
        let event = GameEvent::ManaExpended {
            player_id: PlayerId(0),
            amount_spent: 2,
            new_cumulative: 7,
        };
        assert!(!match_mana_expend(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn expend_wrong_player_no_fire() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            String::new(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::ManaExpend);
        trigger.expend_threshold = Some(4);

        // Opponent spends mana — should not fire for our trigger
        let event = GameEvent::ManaExpended {
            player_id: PlayerId(1),
            amount_spent: 5,
            new_cumulative: 5,
        };
        assert!(!match_mana_expend(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn expend_multiple_thresholds() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            String::new(),
            Zone::Battlefield,
        );

        // Expend 4 trigger
        let mut trigger4 = make_trigger(TriggerMode::ManaExpend);
        trigger4.expend_threshold = Some(4);

        // Expend 8 trigger
        let mut trigger8 = make_trigger(TriggerMode::ManaExpend);
        trigger8.expend_threshold = Some(8);

        // Spend 5, cumulative=5 → crosses 4, not 8
        let event1 = GameEvent::ManaExpended {
            player_id: PlayerId(0),
            amount_spent: 5,
            new_cumulative: 5,
        };
        assert!(match_mana_expend(
            &event1,
            &trigger4,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
        assert!(!match_mana_expend(
            &event1,
            &trigger8,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        // Spend 4 more, cumulative=9 → crosses 8
        let event2 = GameEvent::ManaExpended {
            player_id: PlayerId(0),
            amount_spent: 4,
            new_cumulative: 9,
        };
        assert!(!match_mana_expend(
            &event2,
            &trigger4,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
        assert!(match_mana_expend(
            &event2,
            &trigger8,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    /// CR 608.2b + CR 608.2c: the player-axis leaves a delayed condition's
    /// slot binder can write into `valid_target` — `SpecificPlayer` for a bound
    /// player slot, `None` for a slot with no referent. The match ends in
    /// `_ => true`, so without their arms a dead slot would admit every player.
    ///
    /// Revert-failing: delete either arm and its negative assertion flips.
    #[test]
    fn player_axis_specific_player_and_none_leaves_do_not_fall_open() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".to_string(),
            Zone::Graveyard,
        );
        let context = test_trigger_source_context(&state, source_id);
        let mut specific = TriggerDefinition::new(TriggerMode::ChangesController {
            side: ControlChangeSide::Loses,
        });
        specific.valid_target = Some(TargetFilter::SpecificPlayer { id: PlayerId(1) });
        assert!(
            valid_player_matches(&specific, &state, PlayerId(1), &context),
            "a bound player slot matches that player"
        );
        assert!(
            !valid_player_matches(&specific, &state, PlayerId(0), &context),
            "a bound player slot matches no other player"
        );
        let mut dead = TriggerDefinition::new(TriggerMode::ChangesController {
            side: ControlChangeSide::Loses,
        });
        dead.valid_target = Some(TargetFilter::None);
        assert!(
            !valid_player_matches(&dead, &state, PlayerId(0), &context)
                && !valid_player_matches(&dead, &state, PlayerId(1), &context),
            "a slot with no referent matches no player"
        );
    }

    /// CR 608.2c ("read the whole text"): the slot binder keeps a bound leaf
    /// under the boolean shape the condition was written in, so `Not`, `Or`
    /// and `And` over bound leaves must be evaluated on the player axis — a
    /// `Not { SpecificPlayer }` that fell through to the wildcard would admit
    /// the one player it names. Three players, so a multi-live `Or` has a
    /// player outside it.
    ///
    /// Revert-failing: drop any of the three arms and that shape's negative
    /// assertion flips.
    #[test]
    fn player_axis_bound_leaves_keep_their_boolean_shape() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".to_string(),
            Zone::Graveyard,
        );
        let context = test_trigger_source_context(&state, source_id);
        let matches = |filter: TargetFilter, player: PlayerId| {
            let mut trigger = TriggerDefinition::new(TriggerMode::ChangesController {
                side: ControlChangeSide::Loses,
            });
            trigger.valid_target = Some(filter);
            valid_player_matches(&trigger, &state, player, &context)
        };
        let bound = |id: PlayerId| TargetFilter::SpecificPlayer { id };
        let not_bound = TargetFilter::Not {
            filter: Box::new(bound(PlayerId(1))),
        };
        assert!(
            !matches(not_bound.clone(), PlayerId(1)),
            "`Not` over a bound player slot excludes that player"
        );
        assert!(
            matches(not_bound, PlayerId(0)),
            "`Not` over a bound player slot admits every other player"
        );
        let either_bound = TargetFilter::Or {
            filters: vec![bound(PlayerId(1)), bound(PlayerId(2))],
        };
        assert!(
            matches(either_bound.clone(), PlayerId(1))
                && matches(either_bound.clone(), PlayerId(2)),
            "`Or` over two live bound slots admits both players"
        );
        assert!(
            !matches(either_bound, PlayerId(0)),
            "`Or` over two live bound slots admits no third player"
        );
        let bound_and_any_player = TargetFilter::And {
            filters: vec![bound(PlayerId(1)), TargetFilter::Player],
        };
        assert!(
            !matches(bound_and_any_player.clone(), PlayerId(0)),
            "`And` over a bound slot excludes a player the slot does not name"
        );
        assert!(
            matches(bound_and_any_player, PlayerId(1)),
            "`And` over a bound slot admits the player every member admits"
        );
    }

    #[test]
    fn player_matches_target_filter_you() {
        let filter = TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You));
        assert!(crate::game::filter::player_matches_target_filter(
            &filter,
            PlayerId(0),
            Some(PlayerId(0))
        ));
        assert!(!crate::game::filter::player_matches_target_filter(
            &filter,
            PlayerId(1),
            Some(PlayerId(0))
        ));
    }

    #[test]
    fn player_matches_target_filter_self_ref_is_false() {
        // SelfRef refers to objects, not players
        assert!(!crate::game::filter::player_matches_target_filter(
            &TargetFilter::SelfRef,
            PlayerId(0),
            Some(PlayerId(0))
        ));
    }

    // ── ExcessDamage trigger matchers ─────────────────────────────

    #[test]
    fn excess_damage_matches_own_source() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::ExcessDamage);

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(1),
            target: TargetRef::Object(ObjectId(2)),
            amount: 5,
            is_combat: false,
            excess: 3,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(match_excess_damage(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn excess_damage_rejects_different_source() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::ExcessDamage);

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(2),
            target: TargetRef::Object(ObjectId(3)),
            amount: 5,
            is_combat: false,
            excess: 3,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(!match_excess_damage(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn excess_damage_rejects_zero_excess() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::ExcessDamage);

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(1),
            target: TargetRef::Object(ObjectId(2)),
            amount: 2,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(!match_excess_damage(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn excess_damage_all_matches_any_source() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::ExcessDamageAll);

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(99),
            target: TargetRef::Object(ObjectId(2)),
            amount: 5,
            is_combat: true,
            excess: 1,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(match_excess_damage_all(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn excess_damage_all_rejects_zero_excess() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::ExcessDamageAll);

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(99),
            target: TargetRef::Object(ObjectId(2)),
            amount: 2,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(!match_excess_damage_all(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn excess_damage_all_noncombat_only_rejects_combat() {
        let state = setup();
        let mut trigger = make_trigger(TriggerMode::ExcessDamageAll);
        trigger.damage_kind = DamageKindFilter::NoncombatOnly;

        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(99),
            target: TargetRef::Object(ObjectId(2)),
            amount: 5,
            is_combat: true,
            excess: 2,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert!(!match_excess_damage_all(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(1)),
            &state
        ));
    }

    #[test]
    fn excess_damage_all_valid_card_filters_target_object() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Treasure Maker".to_string(),
            Zone::Battlefield,
        );
        let opponent_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Creature".to_string(),
            Zone::Battlefield,
        );
        let own_creature = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Own Creature".to_string(),
            Zone::Battlefield,
        );
        for id in [opponent_creature, own_creature] {
            if let Some(obj) = state.objects.get_mut(&id) {
                obj.card_types.core_types.push(CoreType::Creature);
            }
        }

        let mut trigger = make_trigger(TriggerMode::ExcessDamageAll);
        trigger.damage_kind = DamageKindFilter::NoncombatOnly;
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::Opponent),
        ));

        let matching = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(99),
            target: TargetRef::Object(opponent_creature),
            amount: 5,
            is_combat: false,
            excess: 2,
            source_incarnation: None,
            target_incarnation: None,
        };
        let non_matching = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(99),
            target: TargetRef::Object(own_creature),
            amount: 5,
            is_combat: false,
            excess: 2,
            source_incarnation: None,
            target_incarnation: None,
        };

        assert!(match_excess_damage_all(
            &matching,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
        assert!(!match_excess_damage_all(
            &non_matching,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    /// Fix B regression: a `DamageDone` trigger whose `valid_target` is a typed
    /// creature filter (Strax's "deals damage to a creature") fires ONLY on a
    /// creature object recipient — never on a player and never on a
    /// non-creature object. This is the now-populated `valid_target` that
    /// previously fell through to `None` and fired on every recipient.
    #[test]
    fn damage_done_creature_valid_target_gates_recipient_type() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Strax".to_string(),
            Zone::Battlefield,
        );
        let creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "A Creature".to_string(),
            Zone::Battlefield,
        );
        let planeswalker = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "A Planeswalker".to_string(),
            Zone::Battlefield,
        );
        if let Some(obj) = state.objects.get_mut(&creature) {
            obj.card_types.core_types.push(CoreType::Creature);
        }
        if let Some(obj) = state.objects.get_mut(&planeswalker) {
            obj.card_types.core_types.push(CoreType::Planeswalker);
        }

        let mut trigger = make_trigger(TriggerMode::DamageDone);
        // "Whenever Strax deals damage to a creature" — SelfRef source + typed
        // creature recipient.
        trigger.valid_source = Some(TargetFilter::SelfRef);
        trigger.valid_target = Some(TargetFilter::Typed(TypedFilter::creature()));

        let to_creature = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id,
            target: TargetRef::Object(creature),
            amount: 2,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        let to_planeswalker = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id,
            target: TargetRef::Object(planeswalker),
            amount: 2,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        let to_player = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id,
            target: TargetRef::Player(PlayerId(1)),
            amount: 2,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };

        assert!(
            match_damage_done(
                &to_creature,
                &trigger,
                &test_trigger_source_context(&state, source_id),
                &state
            ),
            "creature recipient must fire the trigger"
        );
        assert!(
            !match_damage_done(
                &to_planeswalker,
                &trigger,
                &test_trigger_source_context(&state, source_id),
                &state
            ),
            "non-creature object recipient must not fire"
        );
        assert!(
            !match_damage_done(
                &to_player,
                &trigger,
                &test_trigger_source_context(&state, source_id),
                &state
            ),
            "player recipient must not fire a creature-scoped valid_target"
        );
    }

    // ---------------------------------------------------------------------------
    // CR 702.184a: Station trigger matcher tests
    // ---------------------------------------------------------------------------

    #[test]
    fn stationed_matches_when_spacecraft_id_matches() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::Stationed);
        let event = GameEvent::Stationed {
            spacecraft_id: ObjectId(42),
            creature_id: ObjectId(7),
            counters_added: 3,
        };
        assert!(match_stationed(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(42)),
            &state
        ));
    }

    #[test]
    fn stationed_rejects_when_spacecraft_id_differs() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::Stationed);
        let event = GameEvent::Stationed {
            spacecraft_id: ObjectId(99),
            creature_id: ObjectId(7),
            counters_added: 3,
        };
        // The trigger is bound to ObjectId(42), but the event is about ObjectId(99) —
        // it must NOT fire (no cross-Spacecraft triggering).
        assert!(!match_stationed(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(42)),
            &state
        ));
    }

    #[test]
    fn stationed_rejects_non_station_event() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::Stationed);
        let event = GameEvent::VehicleCrewed {
            vehicle_id: Some(ObjectId(42)),
            source: Some(ObjectIncarnationRef::of(ObjectId(42), 1)),
            creatures: vec![ObjectId(7)],
        };
        // Crew events don't trigger station listeners.
        assert!(!match_stationed(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ObjectId(42)),
            &state
        ));
    }

    // ---------------------------------------------------------------------------
    // CR 702.122 + CR 702.171c: Actor-side Saddle/Crew matcher tests.
    // These guard the compound-subject generalization: the matcher consults
    // `trigger.valid_card` against event.creatures via `matches_target_filter`,
    // so compound subjects (e.g. Tiana) fire on the non-self branch.
    // ---------------------------------------------------------------------------

    /// Insert a creature at a specific object id with an explicit controller and
    /// (optionally) the Legendary supertype. Helper for actor-filter tests.
    fn add_creature(
        state: &mut GameState,
        owner: PlayerId,
        name: &str,
        legendary: bool,
    ) -> ObjectId {
        let id = create_object(
            state,
            crate::types::identifiers::CardId(state.next_object_id),
            owner,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        if legendary {
            obj.card_types
                .supertypes
                .push(crate::types::card_type::Supertype::Legendary);
        }
        id
    }

    #[test]
    fn match_crews_fires_on_self_actor() {
        // Gearshift Ace shape: "Whenever ~ crews a Vehicle". valid_card = SelfRef.
        let mut state = setup();
        let ace = add_creature(&mut state, PlayerId(0), "Gearshift Ace", false);
        let mut trigger = make_trigger(TriggerMode::Crews);
        trigger.valid_card = Some(TargetFilter::SelfRef);

        let event = GameEvent::VehicleCrewed {
            vehicle_id: Some(ObjectId(999)),
            source: Some(ObjectIncarnationRef::of(ObjectId(999), 1)),
            creatures: vec![ace],
        };
        assert!(match_crews(
            &event,
            &trigger,
            &test_trigger_source_context(&state, ace),
            &state
        ));
    }

    #[test]
    fn match_crews_fires_on_compound_non_self_branch() {
        // C5 CRITICAL regression guard. Tiana shape: compound subject
        // Or { SelfRef, Typed(Creature, Legendary, Controller::You, [Another]) }.
        // When a DIFFERENT legendary creature the controller owns crews the Vehicle,
        // the trigger MUST still fire via the Typed branch — source_id membership
        // alone is not enough.
        let mut state = setup();
        let tiana = add_creature(&mut state, PlayerId(0), "Tiana, Angelic Mechanic", true);
        let other_legendary = add_creature(&mut state, PlayerId(0), "Other Legendary", true);

        let mut trigger = make_trigger(TriggerMode::Crews);
        trigger.valid_card = Some(TargetFilter::Or {
            filters: vec![
                TargetFilter::SelfRef,
                TargetFilter::Typed(
                    TypedFilter::creature()
                        .controller(ControllerRef::You)
                        .properties(vec![
                            FilterProp::HasSupertype {
                                value: crate::types::card_type::Supertype::Legendary,
                            },
                            FilterProp::Another,
                        ]),
                ),
            ],
        });

        let event = GameEvent::VehicleCrewed {
            vehicle_id: Some(ObjectId(999)),
            source: Some(ObjectIncarnationRef::of(ObjectId(999), 1)),
            creatures: vec![other_legendary],
        };
        // source_id = tiana (trigger owner); actor = other_legendary (not source).
        // Must fire via the Typed Legendary branch.
        assert!(match_crews(
            &event,
            &trigger,
            &test_trigger_source_context(&state, tiana),
            &state
        ));
    }

    #[test]
    fn match_crews_does_not_fire_when_actor_does_not_match_filter() {
        // Negative: compound-subject filter requires Legendary + You-controlled.
        // A non-legendary creature (even if controlled by You) must NOT match.
        let mut state = setup();
        let tiana = add_creature(&mut state, PlayerId(0), "Tiana, Angelic Mechanic", true);
        let bear = add_creature(&mut state, PlayerId(0), "Grizzly Bears", false);

        let mut trigger = make_trigger(TriggerMode::Crews);
        trigger.valid_card = Some(TargetFilter::Or {
            filters: vec![
                TargetFilter::SelfRef,
                TargetFilter::Typed(
                    TypedFilter::creature()
                        .controller(ControllerRef::You)
                        .properties(vec![
                            FilterProp::HasSupertype {
                                value: crate::types::card_type::Supertype::Legendary,
                            },
                            FilterProp::Another,
                        ]),
                ),
            ],
        });

        let event = GameEvent::VehicleCrewed {
            vehicle_id: Some(ObjectId(999)),
            source: Some(ObjectIncarnationRef::of(ObjectId(999), 1)),
            creatures: vec![bear],
        };
        assert!(!match_crews(
            &event,
            &trigger,
            &test_trigger_source_context(&state, tiana),
            &state
        ));
    }

    #[test]
    fn match_saddles_or_crews_fires_on_either_event_type() {
        // Canyon Vaulter shape: the compound matcher must fire on both Saddled and
        // VehicleCrewed events.
        let mut state = setup();
        let vaulter = add_creature(&mut state, PlayerId(0), "Canyon Vaulter", false);
        let mut trigger = make_trigger(TriggerMode::SaddlesOrCrews);
        trigger.valid_card = Some(TargetFilter::SelfRef);

        let actor = test_trigger_source_context(&state, vaulter);
        let source = ObjectId(999);
        let recipient = test_trigger_source_context(&state, source);
        let crewed = make_trigger(TriggerMode::Crewed);
        let saddled = make_trigger(TriggerMode::Saddled);
        // CR 702.122e + CR 702.171b: only a present recipient gets its own trigger.
        for id in [Some(source), None] {
            let crew = GameEvent::VehicleCrewed {
                vehicle_id: id,
                source: Some(ObjectIncarnationRef::of(source, 1)),
                creatures: vec![vaulter],
            };
            let saddle = GameEvent::Saddled {
                mount_id: id,
                source: Some(ObjectIncarnationRef::of(source, 1)),
                creatures: vec![vaulter],
            };
            assert!(match_saddles_or_crews(&crew, &trigger, &actor, &state));
            assert!(match_saddles_or_crews(&saddle, &trigger, &actor, &state));
            assert_eq!(
                match_vehicle_crewed(&crew, &crewed, &recipient, &state),
                id.is_some()
            );
            assert_eq!(
                match_saddled(&saddle, &saddled, &recipient, &state),
                id.is_some()
            );
        }
    }

    /// Stamp the given object with `CoreType::Creature` so that
    /// `TypeFilter::Permanent` / `TypeFilter::Creature` match against it.
    fn make_creature(state: &mut GameState, id: ObjectId) {
        if let Some(obj) = state.objects.get_mut(&id) {
            obj.card_types.core_types.push(CoreType::Creature);
        }
    }

    #[test]
    fn any_player_sacrifices_permanent_fires_for_controller_and_opponent() {
        // CR 603 + CR 701.21: "Whenever a player sacrifices a permanent" fires when
        // ANY player sacrifices a matching permanent — no controller restriction.
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Merchant of Venom".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, source_id);
        let trigger = parse_trigger_line(
            "Whenever a player sacrifices a permanent, put a +1/+1 counter on this creature.",
            "Merchant of Venom",
        );
        // Fires when controller (PlayerId(0)) sacrifices a permanent they own.
        let sacrificed_by_you = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Your Permanent".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, sacrificed_by_you);
        let event_you = GameEvent::PermanentSacrificed {
            object_id: sacrificed_by_you,
            player_id: PlayerId(0),
            incarnation: None,
        };
        assert!(match_sacrificed(
            &event_you,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        // Fires when opponent (PlayerId(1)) sacrifices their permanent.
        let sacrificed_by_opp = create_object(
            &mut state,
            CardId(102),
            PlayerId(1),
            "Opponent Permanent".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, sacrificed_by_opp);
        let event_opp = GameEvent::PermanentSacrificed {
            object_id: sacrificed_by_opp,
            player_id: PlayerId(1),
            incarnation: None,
        };
        assert!(match_sacrificed(
            &event_opp,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn any_player_sacrifices_another_permanent_excludes_source() {
        // CR 109.1 + CR 603 + CR 701.21: Mazirek's "another permanent" carries
        // FilterProp::Another, which excludes the source from firing its own trigger
        // when the source itself is sacrificed.
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(200),
            PlayerId(0),
            "Mazirek, Kraul Death Priest".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, source_id);
        let trigger = parse_trigger_line(
            "Whenever a player sacrifices another permanent, put a +1/+1 counter on each creature you control.",
            "Mazirek, Kraul Death Priest",
        );

        // A different permanent being sacrificed → fires.
        let other_perm = create_object(
            &mut state,
            CardId(201),
            PlayerId(0),
            "Other Permanent".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, other_perm);
        let event_other = GameEvent::PermanentSacrificed {
            object_id: other_perm,
            player_id: PlayerId(0),
            incarnation: None,
        };
        assert!(match_sacrificed(
            &event_other,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        // Mazirek itself being sacrificed → does NOT fire (self-exclusion via Another).
        let event_self = GameEvent::PermanentSacrificed {
            object_id: source_id,
            player_id: PlayerId(0),
            incarnation: None,
        };
        assert!(!match_sacrificed(
            &event_self,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        // Opponent sacrificing their own permanent also fires (any-player scope).
        let opp_perm = create_object(
            &mut state,
            CardId(202),
            PlayerId(1),
            "Opponent Permanent".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, opp_perm);
        let event_opp = GameEvent::PermanentSacrificed {
            object_id: opp_perm,
            player_id: PlayerId(1),
            incarnation: None,
        };
        assert!(match_sacrificed(
            &event_opp,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    // CR 603.2 + CR 701.21: "Whenever you sacrifice a <subtype>" — the valid_card
    // filter must consult the sacrificed object's subtypes and its controller.
    // Astrid Peth shape: "Whenever you sacrifice a Clue or Food, ~ explores."
    #[test]
    fn sacrifice_subtype_trigger_fires_when_controller_sacs_matching_subtype() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(300),
            PlayerId(0),
            "Astrid Peth".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, source_id);
        let trigger = parse_trigger_line(
            "Whenever you sacrifice a Clue or Food, ~ explores.",
            "Astrid Peth",
        );

        // You sacrifice a Food token → fires.
        let food = create_object(
            &mut state,
            CardId(301),
            PlayerId(0),
            "Food Token".to_string(),
            Zone::Graveyard,
        );
        if let Some(obj) = state.objects.get_mut(&food) {
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.card_types.subtypes.push("Food".to_string());
            obj.is_token = true;
        }
        let food_event = GameEvent::PermanentSacrificed {
            object_id: food,
            player_id: PlayerId(0),
            incarnation: None,
        };
        assert!(match_sacrificed(
            &food_event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        // You sacrifice a Clue token → fires (disjunction branch).
        let clue = create_object(
            &mut state,
            CardId(302),
            PlayerId(0),
            "Clue Token".to_string(),
            Zone::Graveyard,
        );
        if let Some(obj) = state.objects.get_mut(&clue) {
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.card_types.subtypes.push("Clue".to_string());
            obj.is_token = true;
        }
        let clue_event = GameEvent::PermanentSacrificed {
            object_id: clue,
            player_id: PlayerId(0),
            incarnation: None,
        };
        assert!(match_sacrificed(
            &clue_event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn sacrifice_subtype_trigger_rejects_non_matching_subtype() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(310),
            PlayerId(0),
            "Astrid Peth".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, source_id);
        let trigger = parse_trigger_line(
            "Whenever you sacrifice a Clue or Food, ~ explores.",
            "Astrid Peth",
        );

        // You sacrifice a Treasure (different subtype) → does NOT fire.
        let treasure = create_object(
            &mut state,
            CardId(311),
            PlayerId(0),
            "Treasure Token".to_string(),
            Zone::Graveyard,
        );
        if let Some(obj) = state.objects.get_mut(&treasure) {
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.card_types.subtypes.push("Treasure".to_string());
            obj.is_token = true;
        }
        let event = GameEvent::PermanentSacrificed {
            object_id: treasure,
            player_id: PlayerId(0),
            incarnation: None,
        };
        assert!(!match_sacrificed(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        // You sacrifice a plain creature (no Food subtype) → does NOT fire.
        let creature = create_object(
            &mut state,
            CardId(312),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Graveyard,
        );
        make_creature(&mut state, creature);
        let event = GameEvent::PermanentSacrificed {
            object_id: creature,
            player_id: PlayerId(0),
            incarnation: None,
        };
        assert!(!match_sacrificed(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn sacrifice_subtype_trigger_rejects_opponent_sacrifice() {
        // CR 109.4: "you sacrifice" scopes to the source's controller. An opponent
        // sacrificing a matching token must NOT fire the controller's trigger.
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(320),
            PlayerId(0),
            "Astrid Peth".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, source_id);
        let trigger = parse_trigger_line(
            "Whenever you sacrifice a Clue or Food, ~ explores.",
            "Astrid Peth",
        );

        // Opponent sacrifices their Food → does NOT fire.
        let opp_food = create_object(
            &mut state,
            CardId(321),
            PlayerId(1),
            "Opponent Food".to_string(),
            Zone::Graveyard,
        );
        if let Some(obj) = state.objects.get_mut(&opp_food) {
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.card_types.subtypes.push("Food".to_string());
            obj.is_token = true;
        }
        let event = GameEvent::PermanentSacrificed {
            object_id: opp_food,
            player_id: PlayerId(1),
            incarnation: None,
        };
        assert!(!match_sacrificed(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn explored_trigger_filters_exploring_creature_controller() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(340),
            PlayerId(0),
            "Wildgrowth Walker".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, source_id);
        let controlled_explorer = create_object(
            &mut state,
            CardId(341),
            PlayerId(0),
            "Merfolk Branchwalker".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, controlled_explorer);
        let opponent_explorer = create_object(
            &mut state,
            CardId(342),
            PlayerId(1),
            "Opponent Scout".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, opponent_explorer);
        let trigger = parse_trigger_line(
            "Whenever a creature you control explores, put a +1/+1 counter on this creature and you gain 3 life.",
            "Wildgrowth Walker",
        );

        let controlled_event = GameEvent::Explored {
            explorer: state
                .capture_event_object_snapshot(controlled_explorer)
                .map(Box::new),
            revealed: Some(ExploredCard::Nonland),
        };
        assert!(match_explored(
            &controlled_event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        let opponent_event = GameEvent::Explored {
            explorer: state
                .capture_event_object_snapshot(opponent_explorer)
                .map(Box::new),
            revealed: Some(ExploredCard::Nonland),
        };
        assert!(!match_explored(
            &opponent_event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        // CR 701.44b: explore triggers match only `GameEvent::Explored`; the
        // instruction's `EffectResolved` bookkeeping for the same explorer
        // (which a replaced explore also emits, CR 603.2g) never fires them.
        let generic_completion = GameEvent::EffectResolved {
            kind: EffectKind::Explore,
            source_id: controlled_explorer,
            subject: None,
        };
        assert!(!match_explored(
            &generic_completion,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    /// CR 603.10 + CR 702.26b + CR 702.26d: an explorer still on the
    /// battlefield but phased out when its explore is checked is treated as
    /// though it does not exist, so neither the explore matcher nor the
    /// "that many" subject count sees it; phased back in, both do.
    #[test]
    fn explore_triggers_skip_a_phased_out_explorer() {
        use crate::game::game_object::{PhaseOutCause, PhaseStatus};

        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(343),
            PlayerId(0),
            "Wildgrowth Walker".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, source_id);
        let explorer = create_object(
            &mut state,
            CardId(344),
            PlayerId(0),
            "Merfolk Branchwalker".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, explorer);
        let trigger = parse_trigger_line(
            "Whenever a creature you control explores, put a +1/+1 counter on this creature and you gain 3 life.",
            "Wildgrowth Walker",
        );
        let filter = trigger
            .valid_card
            .clone()
            .expect("the trigger names \"a creature you control\"");
        let event = GameEvent::Explored {
            explorer: state.capture_event_object_snapshot(explorer).map(Box::new),
            revealed: Some(ExploredCard::Land),
        };

        state.objects.get_mut(&explorer).unwrap().phase_status = PhaseStatus::PhasedOut {
            cause: PhaseOutCause::Directly,
        };
        let context = test_trigger_source_context(&state, source_id);
        assert!(!match_explored(&event, &trigger, &context, &state));
        assert_eq!(
            count_matching_trigger_event_subjects(&state, &context, &filter, &event),
            0
        );

        state.objects.get_mut(&explorer).unwrap().phase_status = PhaseStatus::PhasedIn;
        let context = test_trigger_source_context(&state, source_id);
        assert!(match_explored(&event, &trigger, &context, &state));
        assert_eq!(
            count_matching_trigger_event_subjects(&state, &context, &filter, &event),
            1
        );
    }

    /// CR 701.44a + CR 701.44b: each qualified trigger fires only on its own
    /// revealed-card branch; the unqualified trigger fires on every explore,
    /// including one that revealed nothing (an empty library).
    #[test]
    fn explored_trigger_reads_revealed_card_qualifier() {
        let mut state = setup();
        let nicanzil = create_object(
            &mut state,
            CardId(345),
            PlayerId(0),
            "Nicanzil, Current Conductor".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, nicanzil);
        let walker = create_object(
            &mut state,
            CardId(346),
            PlayerId(0),
            "Wildgrowth Walker".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, walker);
        let explorer = create_object(
            &mut state,
            CardId(347),
            PlayerId(0),
            "Merfolk Branchwalker".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, explorer);

        let land_trigger = parse_trigger_line(
            "Whenever a creature you control explores a land card, you may put a land card from your hand onto the battlefield tapped.",
            "Nicanzil, Current Conductor",
        );
        let nonland_trigger = parse_trigger_line(
            "Whenever a creature you control explores a nonland card, put a +1/+1 counter on Nicanzil.",
            "Nicanzil, Current Conductor",
        );
        let any_trigger = parse_trigger_line(
            "Whenever a creature you control explores, put a +1/+1 counter on this creature and you gain 3 life.",
            "Wildgrowth Walker",
        );

        let snapshot = state.capture_event_object_snapshot(explorer).map(Box::new);
        let event = |revealed| GameEvent::Explored {
            explorer: snapshot.clone(),
            revealed,
        };
        let fires = |trigger: &TriggerDefinition, source, revealed| {
            match_explored(
                &event(revealed),
                trigger,
                &test_trigger_source_context(&state, source),
                &state,
            )
        };
        let land = Some(ExploredCard::Land);
        let nonland = Some(ExploredCard::Nonland);

        assert_eq!(
            [
                fires(&land_trigger, nicanzil, land),
                fires(&land_trigger, nicanzil, nonland),
                fires(&land_trigger, nicanzil, None),
            ],
            [true, false, false],
            "\"explores a land card\" fires only on a revealed land"
        );
        assert_eq!(
            [
                fires(&nonland_trigger, nicanzil, land),
                fires(&nonland_trigger, nicanzil, nonland),
                fires(&nonland_trigger, nicanzil, None),
            ],
            [false, true, false],
            "\"explores a nonland card\" fires only on a revealed nonland card"
        );
        assert_eq!(
            [
                fires(&any_trigger, walker, land),
                fires(&any_trigger, walker, nonland),
                fires(&any_trigger, walker, None),
            ],
            [true, true, true],
            "an unqualified explore trigger fires on every explore"
        );
    }

    /// CR 701.44c + CR 400.7: an explore trigger judges the event's snapshot of
    /// the exploring permanent, never the live object at its id. A departed
    /// explorer matches by its last known controller and the revealed-card
    /// qualifier; a snapshot dropped from a viewer's copy matches nothing; the
    /// batch subject count reads the same predicate.
    #[test]
    fn explored_trigger_matches_departed_snapshot_by_lki_controller() {
        let mut state = setup();
        let walker = create_object(
            &mut state,
            CardId(350),
            PlayerId(0),
            "Wildgrowth Walker".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, walker);
        let opponent_walker = create_object(
            &mut state,
            CardId(351),
            PlayerId(1),
            "Wildgrowth Walker".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, opponent_walker);
        let nicanzil = create_object(
            &mut state,
            CardId(352),
            PlayerId(0),
            "Nicanzil, Current Conductor".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, nicanzil);
        let explorer = create_object(
            &mut state,
            CardId(353),
            PlayerId(0),
            "Merfolk Branchwalker".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, explorer);
        let snapshot = state
            .capture_event_object_snapshot(explorer)
            .expect("the explorer is on the battlefield");

        let any_trigger = parse_trigger_line(
            "Whenever a creature you control explores, put a +1/+1 counter on this creature and you gain 3 life.",
            "Wildgrowth Walker",
        );
        let nonland_trigger = parse_trigger_line(
            "Whenever a creature you control explores a nonland card, put a +1/+1 counter on Nicanzil.",
            "Nicanzil, Current Conductor",
        );
        let filter = any_trigger
            .valid_card
            .clone()
            .expect("\"a creature you control\" is a valid_card filter");
        let land_event = GameEvent::Explored {
            explorer: Some(Box::new(snapshot.clone())),
            revealed: Some(ExploredCard::Land),
        };
        let redacted_event = GameEvent::Explored {
            explorer: None,
            revealed: Some(ExploredCard::Land),
        };

        let observe = |state: &GameState, trigger: &TriggerDefinition, source, event| {
            let context = test_trigger_source_context(state, source);
            (
                match_explored(event, trigger, &context, state),
                count_matching_trigger_event_subjects(state, &context, &filter, event),
            )
        };

        // The explorer ceased to exist: no live object answers its id.
        let departed = state.objects.remove(&explorer).expect("explorer exists");
        assert!(!state.objects.contains_key(&explorer));
        assert_eq!(
            observe(&state, &any_trigger, walker, &land_event),
            (true, 1),
            "the departed explorer's LKI controller is the observer's controller"
        );
        assert_eq!(
            observe(&state, &any_trigger, opponent_walker, &land_event),
            (false, 0),
            "an opponent's observer does not see a creature it controls explore"
        );
        assert!(
            !observe(&state, &nonland_trigger, nicanzil, &land_event).0,
            "a land reveal does not satisfy the nonland qualifier"
        );
        assert_eq!(
            observe(&state, &any_trigger, walker, &redacted_event),
            (false, 0),
            "a redacted snapshot names no explorer and fails closed"
        );

        // Hostile reuse: a live opponent creature now answers the same id. The
        // snapshot, not the live object, decides.
        let mut reused = departed;
        reused.controller = PlayerId(1);
        reused.owner = PlayerId(1);
        state.objects.insert(explorer, reused);
        assert_eq!(
            observe(&state, &any_trigger, walker, &land_event),
            (true, 1),
            "the live object reusing the id must not change the match"
        );
        assert_eq!(
            observe(&state, &any_trigger, opponent_walker, &land_event),
            (false, 0),
            "the live object's controller must not make the opponent's observer fire"
        );
    }

    /// CR 701.44a + CR 701.44b: every revealed-card qualifier is a registry key,
    /// so coverage reports each explore-trigger shape as supported.
    #[test]
    fn trigger_registry_keys_every_explored_qualifier() {
        let registry = build_trigger_registry();
        for revealed in [None, Some(ExploredCard::Land), Some(ExploredCard::Nonland)] {
            assert!(
                registry.contains_key(&TriggerMode::Explored { revealed }),
                "registry must key Explored {{ revealed: {revealed:?} }}"
            );
        }
    }

    #[test]
    fn become_renowned_trigger_matches_filtered_controlled_creature() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(343),
            PlayerId(0),
            "Valeron Wardens".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, source_id);
        let controlled = create_object(
            &mut state,
            CardId(344),
            PlayerId(0),
            "Renown Ally".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, controlled);
        let opponent = create_object(
            &mut state,
            CardId(345),
            PlayerId(1),
            "Opponent Renown Creature".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, opponent);
        let trigger = parse_trigger_line(
            "Whenever a creature you control becomes renowned, draw a card.",
            "Valeron Wardens",
        );

        let controlled_event = GameEvent::EffectResolved {
            kind: EffectKind::Renown,
            source_id: controlled,
            subject: None,
        };
        assert!(match_become_renowned(
            &controlled_event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        let opponent_event = GameEvent::EffectResolved {
            kind: EffectKind::Renown,
            source_id: opponent,
            subject: None,
        };
        assert!(!match_become_renowned(
            &opponent_event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn become_renowned_trigger_defaults_to_self_when_unfiltered() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(346),
            PlayerId(0),
            "Self Renown Watcher".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, source_id);
        let other = create_object(
            &mut state,
            CardId(347),
            PlayerId(0),
            "Other Renown Creature".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, other);
        let trigger = make_trigger(TriggerMode::BecomeRenowned);

        assert!(match_become_renowned(
            &GameEvent::EffectResolved {
                kind: EffectKind::Renown,
                source_id,
                subject: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
        assert!(!match_become_renowned(
            &GameEvent::EffectResolved {
                kind: EffectKind::Renown,
                source_id: other,
                subject: None,
            },
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    #[test]
    fn sacrifice_blood_token_trigger_honors_token_property() {
        // CR 111.1 + CR 603.2 + CR 701.21: "Whenever you sacrifice a Blood token"
        // parses with FilterProp::Token, so a non-token object that happens to be a
        // Blood (hypothetical; future-proofs the filter composition) must NOT match.
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(330),
            PlayerId(0),
            "Vampire".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, source_id);
        let trigger = parse_trigger_line(
            "Whenever you sacrifice a Blood token, you gain 1 life.",
            "Vampire",
        );

        // Controller sacrifices a Blood token → fires.
        let blood_token = create_object(
            &mut state,
            CardId(331),
            PlayerId(0),
            "Blood Token".to_string(),
            Zone::Graveyard,
        );
        if let Some(obj) = state.objects.get_mut(&blood_token) {
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.card_types.subtypes.push("Blood".to_string());
            obj.is_token = true;
        }
        let event = GameEvent::PermanentSacrificed {
            object_id: blood_token,
            player_id: PlayerId(0),
            incarnation: None,
        };
        assert!(match_sacrificed(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));

        // Controller sacrifices a non-token artifact (no Blood subtype) → no fire.
        let artifact = create_object(
            &mut state,
            CardId(332),
            PlayerId(0),
            "Random Artifact".to_string(),
            Zone::Graveyard,
        );
        if let Some(obj) = state.objects.get_mut(&artifact) {
            obj.card_types.core_types.push(CoreType::Artifact);
        }
        let event = GameEvent::PermanentSacrificed {
            object_id: artifact,
            player_id: PlayerId(0),
            incarnation: None,
        };
        assert!(!match_sacrificed(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source_id),
            &state
        ));
    }

    // CR 701.62 + CR 701.62b: Manifest Dread actor-side trigger.
    #[test]
    fn match_manifest_dread_fires_for_controller() {
        let mut state = setup();
        let trigger_source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Paranormal Analyst".to_string(),
            Zone::Battlefield,
        );
        // A separate object acts as the effect source (could be the same, usually is).
        let dread_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Dread Source".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::ManifestDread);
        trigger.valid_target = Some(TargetFilter::Controller);

        let event = GameEvent::EffectResolved {
            kind: EffectKind::ManifestDread,
            source_id: dread_source,
            subject: None,
        };
        assert!(match_manifest_dread(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_source),
            &state
        ));

        // Non-manifest-dread effect should not fire.
        let other = GameEvent::EffectResolved {
            kind: EffectKind::Manifest,
            source_id: dread_source,
            subject: None,
        };
        assert!(!match_manifest_dread(
            &other,
            &trigger,
            &test_trigger_source_context(&state, trigger_source),
            &state
        ));
    }

    #[test]
    fn match_manifest_dread_filters_by_controller() {
        let mut state = setup();
        let trigger_source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Paranormal Analyst".to_string(),
            Zone::Battlefield,
        );
        // Opponent performs the manifest-dread action.
        let opp_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Dread Source".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::ManifestDread);
        trigger.valid_target = Some(TargetFilter::Controller);

        let event = GameEvent::EffectResolved {
            kind: EffectKind::ManifestDread,
            source_id: opp_source,
            subject: None,
        };
        // "Whenever you manifest dread" should not fire when the opponent
        // triggers the effect.
        assert!(!match_manifest_dread(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_source),
            &state
        ));
    }

    // CR 708 + CR 701.40b: TurnFaceUp matcher consumes `GameEvent::TurnedFaceUp`
    // and filters on both the face-up object and its controller.
    #[test]
    fn match_turn_face_up_fires_on_turned_face_up_event() {
        let mut state = setup();
        let trigger_source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Growing Dread".to_string(),
            Zone::Battlefield,
        );
        let flipped = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Manifested Creature".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::TurnFaceUp);
        trigger.valid_card = Some(TargetFilter::Any);
        trigger.valid_target = Some(TargetFilter::Controller);

        let event = GameEvent::TurnedFaceUp {
            object_id: flipped,
            incarnation: None,
            zone: Some(Zone::Battlefield),
        };
        assert!(match_turn_face_up(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_source),
            &state
        ));
    }

    #[test]
    fn match_turn_face_up_rejects_opponent_controller_for_you_filter() {
        let mut state = setup();
        let trigger_source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Growing Dread".to_string(),
            Zone::Battlefield,
        );
        let flipped = create_object(
            &mut state,
            CardId(2),
            PlayerId(1), // opponent's manifest
            "Opponent Manifested".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::TurnFaceUp);
        trigger.valid_target = Some(TargetFilter::Controller);

        let event = GameEvent::TurnedFaceUp {
            object_id: flipped,
            incarnation: None,
            zone: Some(Zone::Battlefield),
        };
        assert!(!match_turn_face_up(
            &event,
            &trigger,
            &test_trigger_source_context(&state, trigger_source),
            &state
        ));
    }

    /// CR 109.2: Turning a face-down card face up in exile (Clone
    /// Shell / The Creation of Avacyn) must NOT match a battlefield
    /// "whenever a creature/permanent is turned face up" trigger (e.g.,
    /// Pyrotechnic Performer), whether `zone` is explicitly `Some(Zone::Exile)`
    /// or omitted on a legacy event whose live object sits in exile.
    #[test]
    fn match_turn_face_up_rejects_exiled_card_turned_face_up() {
        let mut state = setup();
        let trigger_source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Pyrotechnic Performer".to_string(),
            Zone::Battlefield,
        );
        let exiled = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Exiled Creature".to_string(),
            Zone::Exile,
        );
        state
            .objects
            .get_mut(&exiled)
            .unwrap()
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Creature);
        let mut trigger = make_trigger(TriggerMode::TurnFaceUp);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));

        let ctx = test_trigger_source_context(&state, trigger_source);
        let exiled_stamped = GameEvent::TurnedFaceUp {
            object_id: exiled,
            incarnation: Some(state.objects[&exiled].incarnation),
            zone: Some(Zone::Exile),
        };
        assert!(
            !match_turn_face_up(&exiled_stamped, &trigger, &ctx, &state),
            "CR 109.2: TurnedFaceUp in Exile must not fire battlefield TurnFaceUp trigger"
        );

        let exiled_legacy = GameEvent::TurnedFaceUp {
            object_id: exiled,
            incarnation: None,
            zone: None,
        };
        assert!(
            !match_turn_face_up(&exiled_legacy, &trigger, &ctx, &state),
            "CR 109.2: legacy TurnedFaceUp without zone must check live object's zone"
        );
    }

    #[test]
    fn match_actor_against_filter_falls_back_tosource_id_when_valid_card_is_none() {
        // Forge-format ingest produces trigger defs without valid_card. The matcher
        // must degrade gracefully to a source_id membership check.
        let state = setup();
        let trigger = make_trigger(TriggerMode::Crews); // valid_card defaults to None
        let source = ObjectId(42);

        let event = GameEvent::VehicleCrewed {
            vehicle_id: Some(ObjectId(999)),
            source: Some(ObjectIncarnationRef::of(ObjectId(999), 1)),
            creatures: vec![source],
        };
        assert!(match_crews(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));

        let wrong_event = GameEvent::VehicleCrewed {
            vehicle_id: Some(ObjectId(999)),
            source: Some(ObjectIncarnationRef::of(ObjectId(999), 1)),
            creatures: vec![ObjectId(7)],
        };
        assert!(!match_crews(
            &wrong_event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    /// Issue #311 — Undead Alchemist class. The matcher must consult
    /// `valid_card.controller` together with `origin` so the trigger fires
    /// only when an opponent's creature card moves from library to graveyard
    /// (CR 109.5 + CR 603.6c). The user-reported softlock was the source's
    /// own death (Battlefield → Graveyard, controller=You) erroneously
    /// firing this trigger.
    #[test]
    fn changes_zone_undead_alchemist_excludes_self_battlefield_death() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(311),
            PlayerId(0),
            "Undead Alchemist".to_string(),
            Zone::Battlefield,
        );

        let mut trigger = make_trigger(TriggerMode::ChangesZone);
        trigger.origin = Some(Zone::Library);
        trigger.destination = Some(Zone::Graveyard);
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::Opponent),
        ));

        // (a) Source's OWN death (Battlefield → Graveyard, controller=You)
        //     MUST NOT fire. This is the symptom the user reported.
        let self_dying = GameEvent::ZoneChanged {
            object_id: source,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                core_types: vec![CoreType::Creature],
                controller: PlayerId(0),
                owner: PlayerId(0),
                arrival: crate::types::game_state::ArrivalIdentity {
                    owner: PlayerId(0),
                    controller: PlayerId(0),
                },
                ..ZoneChangeRecord::test_minimal(source, Some(Zone::Battlefield), Zone::Graveyard)
            }),
        };
        assert!(
            !match_changes_zone(
                &self_dying,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "trigger must not fire on the source's own battlefield death"
        );

        // (b) The controller's OWN creature being milled (Library → Graveyard,
        //     controller=You) MUST NOT fire (valid_card.controller=Opponent).
        let own_milled = ObjectId(100);
        let own_milled_event = GameEvent::ZoneChanged {
            object_id: own_milled,
            from: Some(Zone::Library),
            to: Zone::Graveyard,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                core_types: vec![CoreType::Creature],
                controller: PlayerId(0),
                owner: PlayerId(0),
                arrival: crate::types::game_state::ArrivalIdentity {
                    owner: PlayerId(0),
                    controller: PlayerId(0),
                },
                ..ZoneChangeRecord::test_minimal(own_milled, Some(Zone::Library), Zone::Graveyard)
            }),
        };
        assert!(
            !match_changes_zone(
                &own_milled_event,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "trigger must not fire on the controller's own milled creature"
        );

        // (c) An opponent's creature dying (Battlefield → Graveyard,
        //     controller=Opponent) MUST NOT fire because the origin is
        //     restricted to Library.
        let opp_dying = ObjectId(101);
        let opp_dying_event = GameEvent::ZoneChanged {
            object_id: opp_dying,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                core_types: vec![CoreType::Creature],
                controller: PlayerId(1),
                owner: PlayerId(1),
                arrival: crate::types::game_state::ArrivalIdentity {
                    owner: PlayerId(1),
                    controller: PlayerId(1),
                },
                ..ZoneChangeRecord::test_minimal(
                    opp_dying,
                    Some(Zone::Battlefield),
                    Zone::Graveyard,
                )
            }),
        };
        assert!(
            !match_changes_zone(
                &opp_dying_event,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "trigger must not fire when origin is Battlefield, not Library"
        );

        // (d) An opponent's creature card being milled (Library → Graveyard,
        //     controller=Opponent) — the intended firing condition.
        let opp_milled = ObjectId(102);
        let opp_milled_event = GameEvent::ZoneChanged {
            object_id: opp_milled,
            from: Some(Zone::Library),
            to: Zone::Graveyard,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                core_types: vec![CoreType::Creature],
                controller: PlayerId(1),
                owner: PlayerId(1),
                arrival: crate::types::game_state::ArrivalIdentity {
                    owner: PlayerId(1),
                    controller: PlayerId(1),
                },
                ..ZoneChangeRecord::test_minimal(opp_milled, Some(Zone::Library), Zone::Graveyard)
            }),
        };
        assert!(
            match_changes_zone(
                &opp_milled_event,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "trigger must fire when an opponent's creature card is milled"
        );
    }

    /// CR 701.30b-c: match_clash fires when the controller of the trigger
    /// source is either player participating in the clash.
    #[test]
    fn clash_trigger_fires_for_controller() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(701),
            PlayerId(0),
            "Entangling Trap".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::Clashed);
        trigger.valid_target = Some(TargetFilter::Controller);

        // Controller (P0) initiates the clash — fires.
        let event = GameEvent::Clash {
            controller: PlayerId(0),
            opponent: PlayerId(1),
            controller_mana_value: None,
            opponent_mana_value: None,
            result: crate::types::events::ClashResult::Won,
        };
        assert!(
            match_clash(
                &event,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "clash trigger must fire for controller"
        );

        // Controller (P0) is the chosen opponent and still clashes — fires.
        let event2 = GameEvent::Clash {
            controller: PlayerId(1),
            opponent: PlayerId(0),
            controller_mana_value: None,
            opponent_mana_value: None,
            result: crate::types::events::ClashResult::Won,
        };
        assert!(
            match_clash(
                &event2,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "clash trigger must fire when controller is the opponent participant"
        );
    }

    /// CR 701.30d + CR 603.4: "Whenever you clash AND WIN" (Sylvan Echoes) carries
    /// the win requirement into MATCHING via `clash_result = Some(Won)`. A lost or
    /// tied clash must NOT match, so no pending (no-op) trigger is ever placed on
    /// the stack — the win requirement is checked when the event occurs, not at
    /// resolution. Only a clash the source's controller WON matches (and the
    /// trigger's plain optional draw then resolves). Mirrors
    /// `clash_trigger_fires_for_controller` but for the win-gated shape.
    #[test]
    fn clash_and_win_trigger_only_matches_on_controller_win() {
        let mut state = setup();
        // Sylvan Echoes is controlled by P0.
        let source = create_object(
            &mut state,
            CardId(702),
            PlayerId(0),
            "Sylvan Echoes".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::Clashed);
        trigger.valid_target = Some(TargetFilter::Controller);
        trigger.clash_result = Some(ClashResult::Won);

        let clash =
            |controller: PlayerId, opponent: PlayerId, result: ClashResult| GameEvent::Clash {
                controller,
                opponent,
                controller_mana_value: None,
                opponent_mana_value: None,
                result,
            };

        // P0 initiated and WON — the only case that creates a pending trigger.
        assert!(
            match_clash(
                &clash(PlayerId(0), PlayerId(1), ClashResult::Won),
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "must match when the controller (P0) won the clash they initiated"
        );
        // P0 was the chosen opponent and WON (controller P1 lost) — still a win
        // for P0, so it matches.
        assert!(
            match_clash(
                &clash(PlayerId(1), PlayerId(0), ClashResult::Lost),
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "must match when the controller (P0) won as the opponent participant"
        );

        // P0 LOST — no pending trigger.
        assert!(
            !match_clash(
                &clash(PlayerId(0), PlayerId(1), ClashResult::Lost),
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "must NOT match a clash the controller lost"
        );
        assert!(
            !match_clash(
                &clash(PlayerId(1), PlayerId(0), ClashResult::Won),
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "must NOT match when the controller lost as the opponent participant"
        );
        // TIED — no pending trigger for either seating.
        assert!(
            !match_clash(
                &clash(PlayerId(0), PlayerId(1), ClashResult::Tied),
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "must NOT match a tied clash"
        );
        assert!(
            !match_clash(
                &clash(PlayerId(1), PlayerId(0), ClashResult::Tied),
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "must NOT match a tied clash regardless of seating"
        );

        // Regression: the plain "you clash" shape (clash_result = None) still
        // fires on any outcome, including a loss.
        trigger.clash_result = None;
        assert!(
            match_clash(
                &clash(PlayerId(1), PlayerId(0), ClashResult::Won),
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "a plain clash trigger must still fire on any outcome"
        );
    }

    /// CR 701.38: match_vote_resolved fires once on VoteResolved events.
    #[test]
    fn vote_resolved_trigger_fires_on_vote_resolved() {
        let state = setup();
        let trigger = make_trigger(TriggerMode::Vote);
        let source = ObjectId(701);

        let event = GameEvent::VoteResolved {
            source_id: source,
            tallies: vec![("friend".to_string(), 2), ("foe".to_string(), 1)],
        };
        assert!(
            match_vote_resolved(
                &event,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "vote trigger must fire on VoteResolved"
        );

        let other = GameEvent::PlayerLost {
            player_id: PlayerId(0),
            reasons: std::collections::BTreeSet::from([crate::types::events::LossReason::Conceded]),
        };
        assert!(
            !match_vote_resolved(
                &other,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "vote trigger must not fire on unrelated events"
        );
    }

    /// CR 603.2 + CR 701.38: parsed vote triggers must route through the
    /// production trigger registry when a vote procedure finishes.
    #[test]
    fn parsed_vote_resolved_trigger_queues_from_process_triggers() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(701),
            PlayerId(0),
            "Model of Unity".to_string(),
            Zone::Battlefield,
        );
        let trigger = parse_trigger_line(
            "Whenever players finish voting, draw a card.",
            "Model of Unity",
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .trigger_definitions
            .push(trigger);

        crate::game::triggers::process_triggers(
            &mut state,
            &[GameEvent::VoteResolved {
                source_id: source,
                tallies: vec![("unity".to_string(), 2)],
            }],
        );

        assert_eq!(state.stack.len(), 1);
        let entry = state.stack.front().expect("expected queued trigger");
        assert_eq!(entry.source_id, source);
        assert_eq!(entry.controller, PlayerId(0));
        assert!(matches!(
            entry.kind,
            StackEntryKind::TriggeredAbility {
                trigger_event: Some(GameEvent::VoteResolved { .. }),
                ..
            }
        ));
    }

    /// Issue #311 end-to-end: parse the Undead Alchemist trigger line and
    /// confirm the parsed `TriggerDefinition` rejects the source's own
    /// battlefield death. Tightens the regression net by exercising the
    /// parse → match pipeline together rather than the matcher in isolation.
    #[test]
    fn undead_alchemist_parsed_trigger_rejects_self_death_end_to_end() {
        let trigger = parse_trigger_line(
            "Whenever a creature card is put into an opponent's graveyard from their library, exile that card.",
            "Undead Alchemist",
        );

        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(311),
            PlayerId(0),
            "Undead Alchemist".to_string(),
            Zone::Battlefield,
        );

        // Self-death: source going from Battlefield → Graveyard, controller=You.
        let self_dying = GameEvent::ZoneChanged {
            object_id: source,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                core_types: vec![CoreType::Creature],
                controller: PlayerId(0),
                owner: PlayerId(0),
                arrival: crate::types::game_state::ArrivalIdentity {
                    owner: PlayerId(0),
                    controller: PlayerId(0),
                },
                ..ZoneChangeRecord::test_minimal(source, Some(Zone::Battlefield), Zone::Graveyard)
            }),
        };
        assert!(
            !match_changes_zone(
                &self_dying,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "parsed Undead Alchemist trigger must not fire on its own death"
        );

        // Opponent's creature milled (Library → Graveyard, controller=Opponent) — fires.
        let opp_milled = ObjectId(102);
        let opp_milled_event = GameEvent::ZoneChanged {
            object_id: opp_milled,
            from: Some(Zone::Library),
            to: Zone::Graveyard,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                core_types: vec![CoreType::Creature],
                controller: PlayerId(1),
                owner: PlayerId(1),
                arrival: crate::types::game_state::ArrivalIdentity {
                    owner: PlayerId(1),
                    controller: PlayerId(1),
                },
                ..ZoneChangeRecord::test_minimal(opp_milled, Some(Zone::Library), Zone::Graveyard)
            }),
        };
        assert!(
            match_changes_zone(
                &opp_milled_event,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "parsed Undead Alchemist trigger must fire when an opponent's creature is milled"
        );
    }

    /// CR 104.3a: match_loses_game fires when a PlayerLost event is received
    /// and the losing player passes valid_player_matches (or no filter is set).
    #[test]
    fn loses_game_trigger_fires_on_player_lost_event() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Withengar Unbound".to_string(),
            Zone::Battlefield,
        );

        // Unscoped trigger (any player loses) — should fire for any player.
        let mut trigger = make_trigger(TriggerMode::LosesGame);

        let opp_lost = GameEvent::PlayerLost {
            player_id: PlayerId(1),
            reasons: std::collections::BTreeSet::from([crate::types::events::LossReason::Conceded]),
        };
        assert!(
            match_loses_game(
                &opp_lost,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "unscoped trigger must fire when any player loses"
        );

        let my_lost = GameEvent::PlayerLost {
            player_id: PlayerId(0),
            reasons: std::collections::BTreeSet::from([crate::types::events::LossReason::Conceded]),
        };
        assert!(
            match_loses_game(
                &my_lost,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "unscoped trigger must fire when controller loses"
        );

        // Non-PlayerLost event must not fire.
        let non_lost = GameEvent::EffectResolved {
            kind: EffectKind::Draw,
            source_id: source,
            subject: None,
        };
        assert!(
            !match_loses_game(
                &non_lost,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "trigger must not fire for non-PlayerLost events"
        );

        // Controller-scoped trigger — only fires when controller loses.
        trigger.valid_target = Some(TargetFilter::Controller);
        assert!(
            !match_loses_game(
                &opp_lost,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "controller-scoped trigger must not fire when opponent loses"
        );
        assert!(
            match_loses_game(
                &my_lost,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "controller-scoped trigger must fire when controller loses"
        );
    }

    // -----------------------------------------------------------------------
    // count_trigger_subjects_in_batch — building block for "one or more
    // <FILTER> <verb>" batched-trigger subject counting (issue #707).
    // -----------------------------------------------------------------------

    fn make_dragon(state: &mut GameState, controller: PlayerId, name: &str) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            controller,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.subtypes.push("Dragon".to_string());
        obj.base_card_types = obj.card_types.clone();
        id
    }

    fn make_non_dragon(state: &mut GameState, controller: PlayerId, name: &str) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            controller,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.subtypes.push("Soldier".to_string());
        obj.base_card_types = obj.card_types.clone();
        id
    }

    /// CR 603.2c: `count_trigger_subjects_in_batch` filters
    /// `AttackersDeclared.attacker_ids` against the trigger's `valid_card`
    /// and returns the count — three Dragons among four attackers ⇒ 3.
    #[test]
    fn count_trigger_subjects_filters_attack_batch_by_subtype() {
        let mut state = setup();
        let source = make_dragon(&mut state, PlayerId(0), "Ur-Dragon");
        let d2 = make_dragon(&mut state, PlayerId(0), "Helper A");
        let d3 = make_dragon(&mut state, PlayerId(0), "Helper B");
        let non = make_non_dragon(&mut state, PlayerId(0), "Lowly Soldier");
        let event = GameEvent::AttackersDeclared {
            attacker_ids: vec![source, d2, d3, non],
            defending_player: PlayerId(1),
            attacks: vec![],
            declaration_records: Vec::new(),
        };
        let filter = TargetFilter::Typed(
            TypedFilter::card()
                .controller(ControllerRef::You)
                .subtype("Dragon".to_string()),
        );
        let count = count_trigger_subjects_in_batch(
            &state,
            Some(&filter),
            &test_trigger_source_context(&state, source),
            std::slice::from_ref(&event),
        );
        assert_eq!(count, Some(3));
    }

    fn make_sphinx(state: &mut GameState, controller: PlayerId, name: &str) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            controller,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.subtypes.push("Sphinx".to_string());
        obj.base_card_types = obj.card_types.clone();
        id
    }

    /// CR 603.2c + CR 109.5: `count_trigger_subjects_in_batch` with the parsed
    /// `Sphinxes you control` filter counts only the source controller's Sphinxes
    /// in a mixed-controller attack batch.
    #[test]
    fn count_trigger_subjects_filters_attack_batch_by_controller() {
        let mut state = setup();
        let source = make_sphinx(&mut state, PlayerId(0), "The Ur-Sphinx");
        let p0_sphinx = make_sphinx(&mut state, PlayerId(0), "P0 Helper Sphinx");
        let p1_sphinx = make_sphinx(&mut state, PlayerId(1), "P1 Sphinx");
        let soldier = make_non_dragon(&mut state, PlayerId(0), "Soldier");
        let event = GameEvent::AttackersDeclared {
            attacker_ids: vec![source, p0_sphinx, p1_sphinx, soldier],
            defending_player: PlayerId(1),
            attacks: vec![],
            declaration_records: Vec::new(),
        };
        let filter = TargetFilter::Typed(
            TypedFilter::card()
                .controller(ControllerRef::You)
                .subtype("Sphinx".to_string()),
        );
        let count = count_trigger_subjects_in_batch(
            &state,
            Some(&filter),
            &test_trigger_source_context(&state, source),
            std::slice::from_ref(&event),
        );
        assert_eq!(
            count,
            Some(2),
            "source + P0 Sphinx count; P1's Sphinx and the Soldier are excluded"
        );

        // Positive control: two P0 Sphinxes + Soldier counts two.
        let same_controller = GameEvent::AttackersDeclared {
            attacker_ids: vec![source, p0_sphinx, soldier],
            defending_player: PlayerId(1),
            attacks: vec![],
            declaration_records: Vec::new(),
        };
        assert_eq!(
            count_trigger_subjects_in_batch(
                &state,
                Some(&filter),
                &test_trigger_source_context(&state, source),
                std::slice::from_ref(&same_controller),
            ),
            Some(2)
        );

        // Hostile: an all-P1 batch contains no Sphinx controlled by the source's controller.
        let p1_sphinx_2 = make_sphinx(&mut state, PlayerId(1), "P1 Second Sphinx");
        let all_p1 = GameEvent::AttackersDeclared {
            attacker_ids: vec![p1_sphinx, p1_sphinx_2],
            defending_player: PlayerId(0),
            attacks: vec![],
            declaration_records: Vec::new(),
        };
        assert_eq!(
            count_trigger_subjects_in_batch(
                &state,
                Some(&filter),
                &test_trigger_source_context(&state, source),
                std::slice::from_ref(&all_p1),
            ),
            Some(0)
        );
    }

    /// CR 701.9a: an unfiltered firing of discard reports counts one card per
    /// report — the "that much" of "whenever you discard one or more cards".
    #[test]
    fn count_trigger_subjects_counts_unfiltered_discards() {
        let state = setup();
        let discard = |object_id| GameEvent::Discarded {
            player_id: PlayerId(0),
            object_id,
            source_id: None,
        };
        let count = count_trigger_subjects_in_batch(
            &state,
            None,
            &test_trigger_source_context(&state, ObjectId(99)),
            &[discard(ObjectId(1)), discard(ObjectId(2))],
        );
        assert_eq!(count, Some(2));
    }

    /// An unfiltered non-discard firing returns `None`. Callers use the
    /// existing `EventContextAmount` fallback. An all-discard firing is
    /// counted instead.
    #[test]
    fn count_trigger_subjects_returns_none_without_filter() {
        let state = setup();
        let event = GameEvent::AttackersDeclared {
            attacker_ids: vec![ObjectId(1), ObjectId(2)],
            defending_player: PlayerId(1),
            attacks: vec![],
            declaration_records: Vec::new(),
        };
        let count = count_trigger_subjects_in_batch(
            &state,
            None,
            &test_trigger_source_context(&state, ObjectId(99)),
            std::slice::from_ref(&event),
        );
        assert_eq!(count, None);
    }

    /// CR 603.2c: `SelfRef` is the "this permanent" reference — the trigger
    /// source is its own subject and "that many" degenerates. The caller's
    /// fallback chain (event-amount, then last_effect_count) is the right
    /// path for self-referential batched triggers.
    #[test]
    fn count_trigger_subjects_returns_none_for_self_ref_filter() {
        let state = setup();
        let event = GameEvent::AttackersDeclared {
            attacker_ids: vec![ObjectId(1)],
            defending_player: PlayerId(1),
            attacks: vec![],
            declaration_records: Vec::new(),
        };
        let count = count_trigger_subjects_in_batch(
            &state,
            Some(&TargetFilter::SelfRef),
            &test_trigger_source_context(&state, ObjectId(99)),
            std::slice::from_ref(&event),
        );
        assert_eq!(count, None);
    }

    // CR 702.110b: `match_exploited` scopes the actor via `valid_source` and
    // the sacrificed victim via `valid_card`.

    fn exploit_event_from_real_departure(
        state: &GameState,
        exploiter: ObjectId,
        sacrificed: ObjectId,
    ) -> GameEvent {
        let mut departure_state = state.clone();
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(
            &mut departure_state,
            sacrificed,
            Zone::Graveyard,
            &mut events,
        );
        let record = events
            .iter()
            .find_map(|event| match event {
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Battlefield),
                    record,
                    ..
                } if *object_id == sacrificed => Some(record.clone()),
                _ => None,
            })
            .expect("the fixture's real battlefield departure emits a record");
        GameEvent::CreatureExploited {
            exploiter,
            exploiter_incarnation: None,
            sacrificed,
            record,
        }
    }

    #[test]
    fn exploited_self_ref_matches_self_exploit() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Self Exploiter".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::Exploited);
        trigger.valid_source = Some(TargetFilter::SelfRef);

        let event = exploit_event_from_real_departure(&state, source, source);

        assert!(match_exploited(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn exploited_self_ref_rejects_other_exploiter() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Self Exploiter".to_string(),
            Zone::Battlefield,
        );
        let other = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Other Exploiter".to_string(),
            Zone::Battlefield,
        );
        let mut trigger = make_trigger(TriggerMode::Exploited);
        trigger.valid_source = Some(TargetFilter::SelfRef);

        let event = exploit_event_from_real_departure(&state, other, other);

        assert!(!match_exploited(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn exploited_typed_controller_matches_other_controlled_exploiter() {
        let mut state = setup();
        // "Whenever a creature you control exploits a creature, …": the trigger
        // source and the (different) exploiter share a controller.
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Exploit Payoff".to_string(),
            Zone::Battlefield,
        );
        let other = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Other Exploiter".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&other)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut trigger = make_trigger(TriggerMode::Exploited);
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));

        let event = exploit_event_from_real_departure(&state, other, other);

        assert!(match_exploited(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    #[test]
    fn exploited_victim_filter_uses_departure_record_after_live_identity_changes() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Exploit Payoff".to_string(),
            Zone::Battlefield,
        );
        let actor = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Exploiter".to_string(),
            Zone::Battlefield,
        );
        let victim = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Victim Token".to_string(),
            Zone::Battlefield,
        );
        for id in [actor, victim] {
            let object = state.objects.get_mut(&id).unwrap();
            object.card_types.core_types.push(CoreType::Creature);
            object.base_card_types = object.card_types.clone();
        }
        state.objects.get_mut(&victim).unwrap().is_token = true;

        let event = exploit_event_from_real_departure(&state, actor, victim);
        let GameEvent::CreatureExploited { record, .. } = &event else {
            unreachable!()
        };
        assert!(record.is_token);

        let mut creature = make_trigger(TriggerMode::Exploited);
        creature.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        creature.valid_card = Some(TargetFilter::Typed(TypedFilter::creature()));
        let context = test_trigger_source_context(&state, source);
        assert!(match_exploited(&event, &creature, &context, &state));

        let mut nontoken = creature.clone();
        nontoken.valid_card = Some(TargetFilter::Typed(
            TypedFilter::creature().properties(vec![crate::types::ability::FilterProp::NonToken]),
        ));
        assert!(!match_exploited(&event, &nontoken, &context, &state));

        state.objects.remove(&victim);
        let replacement = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Contradictory Live Object".to_string(),
            Zone::Battlefield,
        );
        let mut replacement_object = state.objects.remove(&replacement).unwrap();
        replacement_object.id = victim;
        replacement_object
            .card_types
            .core_types
            .push(CoreType::Creature);
        replacement_object.is_token = false;
        state.objects.insert(victim, replacement_object);

        assert!(match_exploited(&event, &creature, &context, &state));
        assert!(!match_exploited(&event, &nontoken, &context, &state));
    }

    #[test]
    fn exploited_victim_filter_composes_subtype_negation_and_controller() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Henry Wu".to_string(),
            Zone::Battlefield,
        );
        let actor = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Exploiter".to_string(),
            Zone::Battlefield,
        );
        let human = create_object(
            &mut state,
            CardId(12),
            PlayerId(1),
            "Human Victim".to_string(),
            Zone::Battlefield,
        );
        let zombie = create_object(
            &mut state,
            CardId(13),
            PlayerId(1),
            "Non-Human Victim".to_string(),
            Zone::Battlefield,
        );
        for id in [actor, human, zombie] {
            let object = state.objects.get_mut(&id).unwrap();
            object.card_types.core_types.push(CoreType::Creature);
            object.base_card_types = object.card_types.clone();
        }
        state
            .objects
            .get_mut(&human)
            .unwrap()
            .card_types
            .subtypes
            .push("Human".to_string());
        state
            .objects
            .get_mut(&zombie)
            .unwrap()
            .card_types
            .subtypes
            .push("Zombie".to_string());

        let mut trigger = make_trigger(TriggerMode::Exploited);
        trigger.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::creature()
                .with_type(crate::types::ability::TypeFilter::Non(Box::new(
                    crate::types::ability::TypeFilter::Subtype("Human".to_string()),
                )))
                .controller(ControllerRef::Opponent),
        ));
        let context = test_trigger_source_context(&state, source);
        let nonhuman_event = exploit_event_from_real_departure(&state, actor, zombie);
        let human_event = exploit_event_from_real_departure(&state, actor, human);
        assert!(match_exploited(&nonhuman_event, &trigger, &context, &state));
        assert!(!match_exploited(&human_event, &trigger, &context, &state));
    }

    #[test]
    fn exploited_no_filter_defaults_to_source() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Self Exploiter".to_string(),
            Zone::Battlefield,
        );
        let trigger = make_trigger(TriggerMode::Exploited);
        assert!(trigger.valid_card.is_none());
        assert!(trigger.valid_source.is_none());

        let event = exploit_event_from_real_departure(&state, source, source);

        assert!(match_exploited(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state
        ));
    }

    /// CR 603.10a + CR 400.7 + CR 111.7: a creature that exploits ITSELF satisfies a typed
    /// subject filter ("a creature you control") via its last-known battlefield snapshot.
    /// Drives the REAL zone-change pipeline (`move_to_zone`) so `lki_cache` is populated
    /// exactly as it is in a live game.
    ///
    /// The printed-card half of this test is NOT a discriminating guard, contrary to what
    /// this comment previously claimed: a printed creature card keeps its `core_types` and
    /// `controller` across a zone change, and `filter_inner` has no zone gate, so the
    /// graveyard object still satisfies `Typed { Creature, controller: You }` on the live
    /// path. It passes with the LKI fallback compiled out (verified 2026-07-12).
    ///
    /// The vector that WOULD discriminate is a ceased-to-exist token (CR 111.7), purged
    /// from `state.objects`, which `filter_inner` cannot see at all. That case is covered
    /// for sacrifice by `sacrifice_artifact_trigger_matches_ceased_to_exist_token_via_lki`
    /// and for connive by `connives_typed_filter_matches_ceased_to_exist_token_conniver_via_lki`.
    /// For exploit it is covered by the sibling test
    /// `exploited_typed_filter_matches_ceased_to_exist_token_self_exploiter_via_lki`, which
    /// needed `FilterContext::from_source` to gain the CR 608.2h LKI fallback for the
    /// SOURCE before it could be written: a self-exploiting token is also its own trigger
    /// *source*, so both the subject AND the context had to survive the purge.
    #[test]
    fn exploited_typed_filter_matches_self_sacrificed_exploiter_via_lki() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Sidisi's Faithful".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Real zone-change pipeline: snapshots LKI and strips the graveyard object.
        let mut departure_events = Vec::new();
        crate::game::zones::move_to_zone(
            &mut state,
            source,
            Zone::Graveyard,
            &mut departure_events,
        );
        assert!(state.lki_cache.contains_key(&source));

        let record = departure_events
            .iter()
            .find_map(|event| match event {
                GameEvent::ZoneChanged { record, .. } => Some(record.clone()),
                _ => None,
            })
            .expect("the self-sacrifice fixture emits a departure record");
        let event = GameEvent::CreatureExploited {
            exploiter: source,
            exploiter_incarnation: None,
            sacrificed: source,
            record,
        };

        let mut you = make_trigger(TriggerMode::Exploited);
        you.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        assert!(
            match_exploited(
                &event,
                &you,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "CR 603.10a: self-sacrificed exploiter matches 'a creature you control' via LKI"
        );

        let mut opponent = make_trigger(TriggerMode::Exploited);
        opponent.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::Opponent),
        ));
        assert!(
            !match_exploited(
                &event,
                &opponent,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "an opponent-controlled subject filter must NOT match the controller's own exploiter"
        );
    }

    /// CR 603.10a + CR 111.7 + CR 608.2h: a creature TOKEN that exploits ITSELF has ceased
    /// to exist AND is its own trigger source. Both the SUBJECT and the CONTEXT must
    /// survive the CR 111.7 purge for the typed filter to match.
    ///
    /// This is the vector the sibling test above could not cover. `subject_filter_matches_with_lki`
    /// already answered the SUBJECT from `lki_cache`, but `FilterContext::from_source` still
    /// derived `source_controller` from live `state.objects` — where a purged token no longer
    /// is — so `ControllerRef::You` was unanswerable and the filter failed anyway. CR 608.2h
    /// requires last known information for "a specific object, including the source of the
    /// ability itself"; `from_source` now falls back to `lki_cache` for exactly that.
    ///
    /// Discriminating guard: RED before `from_source` gained the CR 608.2h LKI fallback —
    /// unlike the printed-card sibling, this one cannot pass on the live path, because
    /// `filter_inner` cannot see the purged object at all.
    #[test]
    fn exploited_typed_filter_matches_ceased_to_exist_token_self_exploiter_via_lki() {
        let mut state = setup();
        let token = create_object(
            &mut state,
            CardId(810),
            PlayerId(0),
            "Sidisi's Faithful Token".to_string(),
            Zone::Battlefield,
        );
        if let Some(obj) = state.objects.get_mut(&token) {
            obj.card_types.core_types.push(CoreType::Creature);
            obj.is_token = true;
        }

        // Real zone-change pipeline: snapshots LKI on battlefield exit.
        let mut departure_events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, token, Zone::Graveyard, &mut departure_events);
        assert!(state.lki_cache.contains_key(&token));
        // CR 111.7: the token ceases to exist — purged from `state.objects` before the
        // exploit trigger's filter is evaluated.
        state.objects.remove(&token);
        assert!(
            !state.objects.contains_key(&token),
            "the purge is the discriminating vector — if the token is still live this test \
             is vacuous"
        );

        // The token exploited ITSELF: it is both the exploiter (subject) and the trigger's
        // own source (context).
        let record = departure_events
            .iter()
            .find_map(|event| match event {
                GameEvent::ZoneChanged { record, .. } => Some(record.clone()),
                _ => None,
            })
            .expect("the token self-sacrifice fixture emits a departure record");
        let event = GameEvent::CreatureExploited {
            exploiter: token,
            exploiter_incarnation: None,
            sacrificed: token,
            record,
        };

        let mut you = make_trigger(TriggerMode::Exploited);
        you.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        assert!(
            match_exploited(
                &event,
                &you,
                &test_trigger_source_context(&state, token),
                &state
            ),
            "CR 608.2h: a ceased-to-exist token that exploited itself must still match \
             'a creature you control' — the SOURCE's controller comes from LKI"
        );

        let mut opponent = make_trigger(TriggerMode::Exploited);
        opponent.valid_source = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::Opponent),
        ));
        assert!(
            !match_exploited(
                &event,
                &opponent,
                &test_trigger_source_context(&state, token),
                &state
            ),
            "the LKI fallback must not fabricate a match: an opponent-controlled subject \
             filter must still NOT match the controller's own exploiter"
        );
    }

    /// CR 603.10a + CR 111.7 + CR 701.50a: a conniving creature TOKEN that has ceased
    /// to exist must still satisfy the connive trigger's subject filter.
    ///
    /// A token killed in response to its own connive trigger is purged from
    /// `state.objects` by the CR 111.7 SBA before the connive ability resolves. The
    /// ability still resolves from last-known information (CR 608.2) — the controller
    /// draws and discards — and pushes `EffectResolved { kind: Connive, source_id:
    /// <purged token> }`. `match_connives` then resolves that raw `ObjectId` against
    /// LIVE state, where `filter_inner` finds no object and returns `false`, so
    /// "Whenever a creature you control connives" silently never fires. That clause is
    /// the ONLY connive-trigger shape in the pool — Glorious Purpose, Iron Monger, and
    /// Ultron all parse to the identical `Typed { Creature, controller: You }`.
    ///
    /// Same defect class as issue #754 (Crime Novelist / ceased-to-exist Treasure).
    /// Both sibling matchers — `match_sacrificed` and `exploiter_matches_subject_filter`
    /// — already carry the live-then-LKI fallback. Connive is the one that does not.
    ///
    /// Note the discriminating vector is the CR 111.7 purge, NOT an ordinary trip to
    /// the graveyard: a printed creature card keeps its `core_types` and `controller`
    /// on a zone change, so it still satisfies this filter on the live path.
    ///
    /// Discriminating guard: RED before the fallback is added to `match_connives`.
    #[test]
    fn connives_typed_filter_matches_ceased_to_exist_token_conniver_via_lki() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(800),
            PlayerId(0),
            "Glorious Purpose".to_string(),
            Zone::Battlefield,
        );

        // The real Glorious Purpose trigger, parsed from its real Oracle text.
        let trigger = parse_trigger_line(
            "Whenever a creature you control connives, put a +1/+1 counter on that creature.",
            "Glorious Purpose",
        );
        assert_eq!(trigger.mode, TriggerMode::Connives);
        assert!(
            trigger.valid_card.is_some(),
            "fixture must exercise the typed-filter LKI path, not the None arm"
        );

        // A creature TOKEN connives, then is killed in response to its own trigger.
        let token = create_object(
            &mut state,
            CardId(801),
            PlayerId(0),
            "Robot Villain Token".to_string(),
            Zone::Battlefield,
        );
        if let Some(obj) = state.objects.get_mut(&token) {
            obj.card_types.core_types.push(CoreType::Creature);
            obj.is_token = true;
        }

        // Real zone-change pipeline: snapshots LKI on battlefield exit.
        crate::game::zones::move_to_zone(&mut state, token, Zone::Graveyard, &mut Vec::new());
        assert!(state.lki_cache.contains_key(&token));
        // CR 111.7: the token ceases to exist — purged from `state.objects` before the
        // connive ability resolves and emits its completion event.
        state.objects.remove(&token);

        let event = GameEvent::EffectResolved {
            kind: EffectKind::Connive,
            source_id: token,
            subject: None,
        };
        assert!(
            match_connives(
                &event,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "CR 603.10a: connive trigger must match a ceased-to-exist token conniver via LKI"
        );

        // Negative: an opponent's conniver must NOT fire "a creature YOU control connives".
        let opp_token = create_object(
            &mut state,
            CardId(802),
            PlayerId(1),
            "Robot Villain Token".to_string(),
            Zone::Battlefield,
        );
        if let Some(obj) = state.objects.get_mut(&opp_token) {
            obj.card_types.core_types.push(CoreType::Creature);
            obj.is_token = true;
        }
        crate::game::zones::move_to_zone(&mut state, opp_token, Zone::Graveyard, &mut Vec::new());
        state.objects.remove(&opp_token);
        let opp_event = GameEvent::EffectResolved {
            kind: EffectKind::Connive,
            source_id: opp_token,
            subject: None,
        };
        assert!(
            !match_connives(&opp_event, &trigger, &test_trigger_source_context(&state, source), &state),
            "an opponent's conniver must NOT fire the controller's 'creature you control' trigger via LKI"
        );
    }

    /// CR 400.7 + CR 701.50f: A Connive completion event owns the incarnation
    /// that performed the keyword action. A same-id return neither satisfies
    /// that returned object's self trigger nor changes the typed subject facts
    /// observed by another permanent's "creature you control connives" trigger.
    #[test]
    fn connives_completion_snapshot_does_not_rebind_same_id_return() {
        let mut state = setup();
        let observer = create_object(
            &mut state,
            CardId(830),
            PlayerId(0),
            "Glorious Purpose".to_string(),
            Zone::Battlefield,
        );
        let conniver = create_object(
            &mut state,
            CardId(831),
            PlayerId(0),
            "Original Conniver".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, conniver);
        let original = state
            .capture_connive_subject(conniver)
            .expect("fixture conniver exists before it leaves");

        crate::game::zones::move_to_zone(&mut state, conniver, Zone::Graveyard, &mut Vec::new());
        crate::game::zones::move_to_zone(&mut state, conniver, Zone::Battlefield, &mut Vec::new());
        state.objects.get_mut(&conniver).unwrap().controller = PlayerId(1);
        assert_ne!(
            original.identity(),
            crate::types::identifiers::ObjectIncarnationRef::from_object(&state.objects[&conniver]),
            "reach guard: the returned object must be a distinct incarnation"
        );

        let event = GameEvent::EffectResolved {
            kind: EffectKind::Connive,
            source_id: conniver,
            subject: Some(Box::new(original.snapshot.clone())),
        };

        let self_trigger = make_trigger(TriggerMode::Connives);
        assert!(
            !match_connives(
                &event,
                &self_trigger,
                &test_trigger_source_context(&state, conniver),
                &state
            ),
            "the returned permanent is not the object that connived"
        );

        let typed_trigger = parse_trigger_line(
            "Whenever a creature you control connives, put a +1/+1 counter on that creature.",
            "Glorious Purpose",
        );
        assert!(
            match_connives(
                &event,
                &typed_trigger,
                &test_trigger_source_context(&state, observer),
                &state
            ),
            "the typed Connive subject filter reads the original captured controller, not the returned object"
        );
    }

    /// CR 701.50a: THE ACCEPTANCE SET. Every card in the pool that triggers on connive —
    /// Glorious Purpose, Iron Monger (Sadistic Tycoon), Ultron (Unlimited); three cards,
    /// not four — carries the SAME trigger clause and must therefore lower to the SAME
    /// subject filter. Pinning that here is what makes the look-back fix a fix for the
    /// CLASS rather than for one card: any future connive-trigger card that lowers to a
    /// different filter shape shows up as a failure of this test, not as a silent gap.
    ///
    /// Their differing *effects* are deliberately irrelevant — the trigger's subject
    /// grammar is the axis under test.
    #[test]
    fn all_three_connive_trigger_cards_lower_to_one_subject_filter() {
        let cards: [(&str, &str); 3] = [
            (
                "Glorious Purpose",
                "Whenever a creature you control connives, put a +1/+1 counter on that creature and a plan counter on this enchantment.",
            ),
            (
                "Iron Monger, Sadistic Tycoon",
                "Whenever a creature you control connives, put a +1/+1 counter on each Villain you control.",
            ),
            (
                "Ultron, Unlimited",
                "Whenever a creature you control connives, you may pay {1}. If you do, create a 2/2 colorless Robot Villain artifact creature token.",
            ),
        ];

        let expected = TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You));
        for (name, line) in cards {
            let trigger = parse_trigger_line(line, name);
            assert_eq!(
                trigger.mode,
                TriggerMode::Connives,
                "{name} must lower to TriggerMode::Connives"
            );
            assert_eq!(
                trigger.valid_card.as_ref(),
                Some(&expected),
                "{name} must lower to the one live Connives subject shape \
                 (Typed {{ Creature, controller: You }}) — a new shape here means the \
                 look-back fix no longer covers the whole class"
            );
        }
    }

    /// CR 701.50a: the ordinary path is untouched by the look-back fallback — a conniver
    /// still on the battlefield matches on the LIVE path, and an opponent's conniver still
    /// does not satisfy "a creature you control". Guards against the fallback being
    /// mistaken for a blanket "always match" (the failure mode a vacuous LKI guard hides).
    #[test]
    fn connives_live_conniver_matches_and_opponents_does_not() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(810),
            PlayerId(0),
            "Glorious Purpose".to_string(),
            Zone::Battlefield,
        );
        let trigger = parse_trigger_line(
            "Whenever a creature you control connives, put a +1/+1 counter on that creature.",
            "Glorious Purpose",
        );

        let mine = create_object(
            &mut state,
            CardId(811),
            PlayerId(0),
            "Conniver".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, mine);
        let theirs = create_object(
            &mut state,
            CardId(812),
            PlayerId(1),
            "Conniver".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, theirs);

        let event_of = |id| GameEvent::EffectResolved {
            kind: EffectKind::Connive,
            source_id: id,
            subject: None,
        };
        assert!(
            match_connives(
                &event_of(mine),
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "a live conniver I control must still match on the live path"
        );
        assert!(
            !match_connives(
                &event_of(theirs),
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "an opponent's live conniver must NOT fire 'a creature you control connives'"
        );
    }

    /// CR 701.50a + CR 111.7: the LKI fallback must still enforce the TYPE axis, not just
    /// the controller axis. A ceased-to-exist NON-creature conniver (a permanent made to
    /// connive that is not a creature — CR 701.50a connives a *permanent*) must fail the
    /// `Creature` filter even though its controller matches and its LKI snapshot exists.
    ///
    /// Without this, a fallback that merely answered "was it yours?" would pass the
    /// ceased-to-exist token test above while silently over-firing on every permanent.
    #[test]
    fn connives_lki_fallback_still_enforces_the_type_filter() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(820),
            PlayerId(0),
            "Glorious Purpose".to_string(),
            Zone::Battlefield,
        );
        let trigger = parse_trigger_line(
            "Whenever a creature you control connives, put a +1/+1 counter on that creature.",
            "Glorious Purpose",
        );

        // A Clue token: my permanent, but NOT a creature.
        let clue = create_object(
            &mut state,
            CardId(821),
            PlayerId(0),
            "Clue Token".to_string(),
            Zone::Battlefield,
        );
        if let Some(obj) = state.objects.get_mut(&clue) {
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.is_token = true;
        }
        crate::game::zones::move_to_zone(&mut state, clue, Zone::Graveyard, &mut Vec::new());
        assert!(
            state.lki_cache.contains_key(&clue),
            "fixture must reach the LKI path, not fall out on a missing snapshot"
        );
        state.objects.remove(&clue);

        assert!(
            !match_connives(
                &GameEvent::EffectResolved {
                    kind: EffectKind::Connive,
                    source_id: clue,
                    subject: None,
                },
                &trigger,
                &test_trigger_source_context(&state, source),
                &state,
            ),
            "a ceased-to-exist NON-creature conniver must fail the Creature filter via LKI"
        );
    }

    /// CR 603.10a + CR 111.7: Crime Novelist's "Whenever you sacrifice an
    /// artifact" trigger must look back in time. When a sacrificed Treasure
    /// TOKEN has already ceased to exist (CR 111.7 SBA purge removes it from
    /// `state.objects`), the live `Artifact` type filter can no longer be
    /// evaluated. Without the LKI fallback, `match_sacrificed` returns false and
    /// the trigger silently no-ops (issue #754). With the fallback it matches
    /// against the at-sacrifice snapshot. This is the discriminating guard:
    /// reverting the fallback makes the positive assertion below fail.
    #[test]
    fn sacrifice_artifact_trigger_matches_ceased_to_exist_token_via_lki() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(700),
            PlayerId(0),
            "Crime Novelist".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, source);
        // Crime Novelist's real trigger: typed Artifact filter, controller You.
        let trigger = parse_trigger_line(
            "Whenever you sacrifice an artifact, put a +1/+1 counter on ~ and add {R}.",
            "Crime Novelist",
        );
        assert!(
            trigger.valid_card.is_some(),
            "fixture must exercise the typed-filter LKI path, not the None arm"
        );

        // A Treasure token, sacrificed by the controller.
        let treasure = create_object(
            &mut state,
            CardId(701),
            PlayerId(0),
            "Treasure Token".to_string(),
            Zone::Battlefield,
        );
        if let Some(obj) = state.objects.get_mut(&treasure) {
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.card_types.subtypes.push("Treasure".to_string());
            obj.is_token = true;
        }

        // Real zone-change pipeline: snapshots LKI on battlefield exit.
        crate::game::zones::move_to_zone(&mut state, treasure, Zone::Graveyard, &mut Vec::new());
        assert!(state.lki_cache.contains_key(&treasure));
        // CR 111.7: the token ceases to exist — the SBA purge removes it from
        // `state.objects` BEFORE the trigger scan consumes the event.
        state.objects.remove(&treasure);

        let event = GameEvent::PermanentSacrificed {
            object_id: treasure,
            player_id: PlayerId(0),
            incarnation: None,
        };
        assert!(
            match_sacrificed(&event, &trigger, &test_trigger_source_context(&state, source), &state),
            "CR 603.10a: sacrifice-artifact trigger must match a ceased-to-exist Treasure token via LKI"
        );

        // Negative: opponent-controlled snapshot must NOT match "you sacrifice".
        let opp_treasure = create_object(
            &mut state,
            CardId(702),
            PlayerId(1),
            "Treasure Token".to_string(),
            Zone::Battlefield,
        );
        if let Some(obj) = state.objects.get_mut(&opp_treasure) {
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.card_types.subtypes.push("Treasure".to_string());
            obj.is_token = true;
        }
        crate::game::zones::move_to_zone(
            &mut state,
            opp_treasure,
            Zone::Graveyard,
            &mut Vec::new(),
        );
        state.objects.remove(&opp_treasure);
        let opp_event = GameEvent::PermanentSacrificed {
            object_id: opp_treasure,
            player_id: PlayerId(1),
            incarnation: None,
        };
        assert!(
            !match_sacrificed(&opp_event, &trigger, &test_trigger_source_context(&state, source), &state),
            "an opponent's sacrifice must NOT fire the controller's 'you sacrifice' trigger via LKI"
        );

        // Negative: a non-artifact token (creature) must fail the type filter.
        let bear = create_object(
            &mut state,
            CardId(703),
            PlayerId(0),
            "Bear Token".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, bear);
        if let Some(obj) = state.objects.get_mut(&bear) {
            obj.is_token = true;
        }
        crate::game::zones::move_to_zone(&mut state, bear, Zone::Graveyard, &mut Vec::new());
        state.objects.remove(&bear);
        let bear_event = GameEvent::PermanentSacrificed {
            object_id: bear,
            player_id: PlayerId(0),
            incarnation: None,
        };
        assert!(
            !match_sacrificed(
                &bear_event,
                &trigger,
                &test_trigger_source_context(&state, source),
                &state
            ),
            "a non-artifact token must fail the Artifact type filter even via LKI"
        );
    }

    /// A card reanimated from the shared graveyard by `reanimator`, judged by P0's creature-you-
    /// control trigger over `origin`/`destination`; returns whether the trigger matches.
    fn reanimation_matches(
        format: crate::types::format::FormatConfig,
        pile_owner: PlayerId,
        reanimator: PlayerId,
        destination: Option<Zone>,
    ) -> bool {
        let mut state = GameState::new(format, 2, 1);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Watcher".to_string(),
            Zone::Battlefield,
        );
        let entrant = create_object(
            &mut state,
            CardId(2),
            pile_owner,
            "Entrant".to_string(),
            Zone::Battlefield,
        );
        make_creature(&mut state, entrant);
        state.objects.get_mut(&entrant).unwrap().controller = reanimator;
        let mut trigger = make_trigger(TriggerMode::ChangesZone);
        trigger.origin = Some(Zone::Graveyard);
        trigger.destination = destination;
        trigger.valid_card = Some(TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: Some(ControllerRef::You),
            properties: vec![],
        }));
        let event = GameEvent::ZoneChanged {
            object_id: entrant,
            from: Some(Zone::Graveyard),
            to: Zone::Battlefield,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                core_types: vec![CoreType::Creature],
                owner: pile_owner,
                arrival: crate::types::game_state::ArrivalIdentity {
                    owner: pile_owner,
                    controller: reanimator,
                },
                controller: reanimator,
                ..ZoneChangeRecord::test_minimal(entrant, Some(Zone::Graveyard), Zone::Battlefield)
            }),
        };
        match_changes_zone(
            &event,
            &trigger,
            &test_trigger_source_context(&state, source),
            &state,
        )
    }

    /// CR 603.6a: a trigger naming the battlefield as destination reads the permanent, so only
    /// its controller counts; without a named destination it reads the departed pile.
    #[test]
    fn a_named_battlefield_destination_judges_the_permanent_not_the_pile() {
        use crate::types::format::FormatConfig;
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let named = Some(Zone::Battlefield);
        for format in [FormatConfig::dandan(), FormatConfig::standard()] {
            assert!(
                reanimation_matches(format.clone(), p1, p0, named),
                "reach: P0's own permanent matches"
            );
            assert!(
                !reanimation_matches(format.clone(), p0, p1, named),
                "P1's permanent is not a creature P0 controls"
            );
            assert!(reanimation_matches(format, p1, p0, None));
        }
        assert!(
            reanimation_matches(FormatConfig::dandan(), p0, p1, None),
            "paired: the pile reading"
        );
        assert!(
            !reanimation_matches(FormatConfig::standard(), p0, p1, None),
            "Standard has no shared pile"
        );
    }

    /// Row 10a — the subtype-defended restriction scope never appears in an
    /// "attacked:" trigger position, so the pure type matcher rejects it for
    /// every attack target. The `matches!` has no wildcard, which compiles
    /// silently on a widened arm — this pin is the revert-fail mechanism
    /// (widening the arm to `{ .. }` is the revert).
    #[test]
    fn subtype_defended_scope_never_matches_attack_trigger_position() {
        use crate::types::triggers::AttackTargetFilter;
        let subtype = AttackTargetFilter::Planeswalker {
            subtype: Some("Jace".to_string()),
        };
        for target in [
            crate::game::combat::AttackTarget::Player(PlayerId(0)),
            crate::game::combat::AttackTarget::Planeswalker(ObjectId(7)),
            crate::game::combat::AttackTarget::Battle(ObjectId(9)),
        ] {
            assert!(
                !attack_target_type_matches(target, &subtype),
                "restriction-only subtype scope must not match an attack-trigger position"
            );
        }
        // Paired positive: the pinned value is the real production shape,
        // and the unparameterized arm still matches its own position.
        assert!(
            attack_target_type_matches(
                crate::game::combat::AttackTarget::Planeswalker(ObjectId(7)),
                &AttackTargetFilter::Planeswalker { subtype: None },
            ),
            "reach-guard: the unparameterized Planeswalker arm still matches"
        );
    }

    /// Row 10d — the restriction-only subtype scope never binds an attacked
    /// player for "whenever you attack a player" triggers. `matches!` on
    /// `Some(Player | Monarch)` is false by default for every other variant.
    #[test]
    fn subtype_defended_scope_never_binds_attacked_player() {
        use crate::types::triggers::AttackTargetFilter;
        let mut trigger = make_trigger(TriggerMode::Attacks);
        trigger.attack_target_filter = Some(AttackTargetFilter::Planeswalker {
            subtype: Some("Jace".to_string()),
        });
        assert!(
            !you_attack_binds_attacked_player(&trigger),
            "a restriction-only scope binds no attacked player"
        );
        // Paired positives: the player-typed slots still bind.
        for filter in [AttackTargetFilter::Player, AttackTargetFilter::Monarch] {
            let mut sibling = make_trigger(TriggerMode::Attacks);
            sibling.attack_target_filter = Some(filter);
            assert!(
                you_attack_binds_attacked_player(&sibling),
                "reach-guard: player-typed attack slots still bind"
            );
        }
    }
}
