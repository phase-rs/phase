use crate::game::game_object::ObjectIncarnationRefExt;
use crate::types::game_state::RandomDraw;
use rand::Rng;

use crate::game::game_object::{AttachTarget, GameObject};
use crate::game::layers::ExitLayersFlush;
#[cfg(test)]
use crate::game::zones;
use crate::types::ability::{
    AbilityCondition, ControllerRef, Duration, Effect, EffectError, EffectKind,
    EffectResolutionResult, FilterProp, LibraryPosition, LibraryShuffleMode, OpponentMayScope,
    ParentTargetMissingReason, QuantityExpr, ResolvedAbility, TargetChoiceTiming, TargetFilter,
    TargetRef, TargetSelectionMode, TypeFilter, TypedFilter,
};
#[cfg(test)]
use crate::types::ability::{EffectScope, TapStateChange};
use crate::types::counter::CounterType;
use crate::types::events::GameEvent;
use crate::types::game_state::{
    ChangeZoneArrangementPlan, ChangeZoneMemberEntry, GameState, MassLibraryOrderBatch,
    MassLibraryOrderMember, PendingContinuation, PendingMassLibraryOrderBatches,
    PendingMassLibraryOrderChoice, PendingZoneChangeDelivery, WaitingFor, ZoneChangeAnnouncement,
    ZoneDeliveryExileTracking, ZoneOpponentChooserPurpose,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::player::PlayerId;
use crate::types::proposed_event::ProposedEvent;
use crate::types::zones::{EtbTapState, Zone};

/// CR 303.4f + CR 701.23a: Search effects that put an Aura onto the battlefield
/// "attached to ~" (Light-Paws) or "attached to that/enchanted player" (Curse
/// tutors) carry a `forward_result` Attach sub. Pre-resolve the host so the
/// zone pipeline attaches on entry instead of surfacing a host-choice prompt.
fn forward_result_search_attach_host(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<AttachTarget> {
    forward_result_entry_host_request(state, ability).bound()
}

/// CR 303.4i + CR 608.2c: the host request of a `forward_result` entry, with a
/// host installed by an enclosing search or continuation drain
/// (`resolving_continuation_attach_host`) applied in this one place.
///
/// For the shapes [`entry_host_source`] classifies, the instruction's own words
/// name its host ("that creature", "enchanted creature"), and CR 608.2c has the
/// controller follow the instruction as written: an installed host was
/// computed for the drain, not by these words, so the node's own rule wins.
/// Every other shape keeps the installed host's precedence.
fn forward_result_entry_host_request(
    state: &GameState,
    ability: &ResolvedAbility,
) -> crate::types::proposed_event::TokenHostRequest {
    match (
        entry_host_source(ability),
        state.resolving_continuation_attach_host,
    ) {
        (None, Some(host)) => crate::types::proposed_event::TokenHostRequest::Bound(host),
        (Some(_), _) | (None, None) => resolve_forward_result_search_attach_host(state, ability),
    }
}

/// CR 303.4b + CR 301.5f + CR 608.2c: what names the host of a "return ... to
/// the battlefield attached to <host>" entry whose own announced targets are
/// the cards being returned. Those targets are the attachments, never the host,
/// so the host is read from the rule the instruction's words name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryHostSource {
    /// "attached to that creature" (Unfinished Business): the object the
    /// previous instruction of this resolution put onto the battlefield.
    PriorInstructionResult,
    /// "attached to enchanted creature" (Mantle of the Ancients): the permanent
    /// the source is attached to as this effect resolves, or the last one it
    /// was attached to.
    SourceAttachment,
}

/// The single classification of the [`EntryHostSource`] shapes, read from the
/// AST: a `forward_result` `ChangeZone` to the battlefield whose sub is a
/// mandatory, unconditional `Attach { attachment: SelfRef, .. }` carrying the
/// entry host. `None` for every other shape, which keeps the legacy host rules
/// of [`resolve_forward_result_search_attach_host`].
fn entry_host_source(ability: &ResolvedAbility) -> Option<EntryHostSource> {
    if !ability.forward_result
        || !matches!(
            ability.effect,
            Effect::ChangeZone {
                destination: Zone::Battlefield,
                ..
            }
        )
    {
        return None;
    }
    let sub = ability.sub_ability.as_deref()?;
    let Effect::Attach {
        attachment: TargetFilter::SelfRef,
        target,
        ..
    } = &sub.effect
    else {
        return None;
    };
    if sub.optional || sub.condition.is_some() {
        return None;
    }
    if target.contains_source_attachment_host() {
        return Some(EntryHostSource::SourceAttachment);
    }
    // CR 115.10a: a node that announces its own targets announces the cards it
    // returns. A search put-step's `Any` is the found card, not a declaration.
    let announces_attachments =
        crate::game::ability_utils::node_has_stack_target_declaration_matching(
            ability,
            &|filter| !matches!(filter, TargetFilter::Any),
        );
    (matches!(target, TargetFilter::ParentTarget) && announces_attachments)
        .then_some(EntryHostSource::PriorInstructionResult)
}

/// CR 608.2c + CR 400.7: "that creature" is the object the previous instruction
/// put onto the battlefield, while it is still that object, on the battlefield
/// and phased in (CR 702.26b). `None` when that instruction returned nothing or
/// the object is gone.
fn prior_instruction_result_host(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<AttachTarget> {
    let context = ability.context.forwarded_result_context.as_deref()?;
    context.targets.iter().find_map(|target| match target {
        TargetRef::Object(id)
            if context.object_pin_is_current(*id, state)
                && state.objects.get(id).is_some_and(|object| {
                    object.zone == Zone::Battlefield && object.is_phased_in()
                }) =>
        {
            Some(AttachTarget::Object(*id))
        }
        TargetRef::Object(_) | TargetRef::Player(_) => None,
    })
}

/// CR 303.4b + CR 301.5f + CR 608.2h: "enchanted creature" is the permanent the
/// source is attached to as this effect resolves, or the last one it was
/// attached to if the source left (`targeting::source_attachment_host`). The
/// host's creature type is not required here (Mantle of the Ancients ruling:
/// "even if that permanent is no longer a creature"); attach legality judges
/// it. A phased-out host is treated as though it does not exist (CR 702.26b).
fn source_attachment_entry_host(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<AttachTarget> {
    crate::game::targeting::source_attachment_host(state, ability)
        .filter(|host| {
            state
                .objects
                .get(&host.object_id)
                .is_some_and(|object| object.is_phased_in())
        })
        .map(|host| AttachTarget::Object(host.object_id))
}

/// CR 303.4f + CR 303.4i: the attach host an untargeted resolution-time pick
/// ("return/put an Aura card ... onto the battlefield attached to <host>")
/// delivers with the chosen card's entry. The single entry for every pick
/// route: a lone or random pick, and the multi-candidate
/// `EffectZoneChoice` pause, which parks this answer on its own continuation
/// frame ([`take_paused_pick_attach_host`] reads it back at the answer).
///
/// A host the effect determines (a context reference: `SelfRef`,
/// `ParentTarget`, `Controller`, ...) is specified: when it binds, CR 303.4i
/// judges whether the Aura can legally enchant it. A reference that binds
/// nothing returns `None`, like an unnamed host, and one that now names a new
/// object (CR 400.7) is not detected; CR 303.4i's undefined host is #11713.
/// This route carries an `Option<AttachTarget>`, so an undefined host of the
/// two [`EntryHostSource`] shapes also collapses to `None` here; no printed
/// card of those shapes reaches this route (their nodes announce their
/// targets), and the targeted route enforces it.
/// A host filter that claims a target slot (`Typed`, `Or`,
/// `Player`) is a described host on this route, as in Storm Herald's "return
/// any number of Aura cards from your graveyard to the battlefield attached to
/// creatures you control": the effect does not specify the object, so the
/// Aura's controller chooses one as it enters (CR 303.4f), and the slot the
/// trigger announced never stands in for that choice. A host installed by an
/// enclosing search or continuation drain is that authority's specified host
/// and is delivered unchanged, except for the [`EntryHostSource`] shapes,
/// whose own words name their host ([`forward_result_entry_host_request`]).
pub(crate) fn untargeted_pick_attach_host(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<AttachTarget> {
    let described_host = state.resolving_continuation_attach_host.is_none()
        && ability.forward_result
        && ability.sub_ability.as_ref().is_some_and(|sub| {
            matches!(
                &sub.effect,
                Effect::Attach { target, .. }
                    if crate::types::ability::attach_host_filter_needs_target_slot(target)
            )
        });
    if described_host {
        return None;
    }
    forward_result_search_attach_host(state, ability)
}

/// CR 303.4i + CR 608.2c: take the host a paused untargeted pick by
/// `source_id` parked on its own continuation frame, at the `EffectZoneChoice`
/// answer. The frame is the pick's when its chain head carries the pick's
/// forwarded-result marker: a pick that owns a host is parked as its own frame
/// and never merged into, and a pick without one is never merged into a frame
/// that carries another authority's host, so the marker alone identifies it.
/// Taking it (one-shot) leaves nothing for the tail's drain to install, so the
/// consumed host cannot reach a later instruction.
pub(crate) fn take_paused_pick_attach_host(
    state: &mut GameState,
    source_id: ObjectId,
) -> Option<AttachTarget> {
    let frame = state.ability_continuation_at_top_or_parent_mut()?;
    if !owns_paused_pick_frame(frame, source_id) {
        return None;
    }
    frame.pending.search_attach_host.take()
}

/// CR 303.4i: the host [`take_paused_pick_attach_host`] would take, left in place.
pub(crate) fn paused_pick_attach_host(
    state: &GameState,
    source_id: ObjectId,
) -> Option<AttachTarget> {
    let frame = state.ability_continuation_at_top_or_parent()?;
    if !owns_paused_pick_frame(frame, source_id) {
        return None;
    }
    frame.pending.search_attach_host
}

fn owns_paused_pick_frame(
    frame: &crate::types::resolution::AbilityContinuationFrame,
    source_id: ObjectId,
) -> bool {
    frame
        .pending
        .chain
        .context
        .pending_forwarded_zone_result
        .as_ref()
        .is_some_and(|marker| marker.producer == source_id)
}

fn forward_result_attach_host_targets(ability: &ResolvedAbility) -> &[TargetRef] {
    // CR 601.2c: Deferred search put-steps assign the attach-host target onto
    // the `forward_result` Attach sub, not the ChangeZone head that carries
    // `forward_result = true`. Read the sub's targets when present.
    if let Some(sub) = ability.sub_ability.as_ref() {
        if matches!(sub.effect, Effect::Attach { .. }) && !sub.targets.is_empty() {
            return &sub.targets;
        }
    }
    &ability.targets
}

/// CR 303.4f + CR 303.4i: the single authority for the host a `forward_result`
/// entry is put onto the battlefield attached to. The two [`EntryHostSource`]
/// shapes name a host, so a host that does not bind is undefined
/// ([`TokenHostRequest::Unbound`](crate::types::proposed_event::TokenHostRequest::Unbound));
/// every other shape keeps the legacy rules, where a host that does not bind
/// is not requested (the undefined host of those shapes is #11713).
fn resolve_forward_result_search_attach_host(
    state: &GameState,
    ability: &ResolvedAbility,
) -> crate::types::proposed_event::TokenHostRequest {
    use crate::types::proposed_event::TokenHostRequest;
    match entry_host_source(ability) {
        Some(EntryHostSource::PriorInstructionResult) => {
            TokenHostRequest::from_binding(true, prior_instruction_result_host(state, ability))
        }
        Some(EntryHostSource::SourceAttachment) => {
            TokenHostRequest::from_binding(true, source_attachment_entry_host(state, ability))
        }
        None => {
            TokenHostRequest::from_binding(false, legacy_forward_result_attach_host(state, ability))
        }
    }
}

/// The host rules of every `forward_result` entry shape that
/// [`entry_host_source`] does not classify. Only caller:
/// [`resolve_forward_result_search_attach_host`].
fn legacy_forward_result_attach_host(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<AttachTarget> {
    if !ability.forward_result {
        return None;
    }
    let sub = ability.sub_ability.as_ref()?;
    let Effect::Attach {
        attachment, target, ..
    } = &sub.effect
    else {
        return None;
    };
    if !matches!(attachment, TargetFilter::SelfRef) {
        return None;
    }
    let targets = forward_result_attach_host_targets(ability);
    match target {
        TargetFilter::SelfRef => ability.self_ref_binding(state).map(AttachTarget::Object),
        // CR 303.4b + CR 109.4: "attached to you" (Lynde, Cheerful Tormentor)
        // binds the Aura host to the resolving ability's controller.
        TargetFilter::Controller => Some(AttachTarget::Player(ability.controller)),
        // CR 608.2b: the attachment host names the same unavailable
        // announcement, not the event subject or the source's existing host.
        TargetFilter::ParentTarget
            if sub.has_authoritative_empty_binding()
                || ability.has_authoritative_empty_binding() =>
        {
            None
        }
        // CR 400.7: an event-subject host that became a new object names no host;
        // the source's prior host must not stand in for it (CR 301.5e).
        TargetFilter::ParentTarget
            if targets.is_empty()
                && crate::game::targeting::resolve_event_referent(
                    state,
                    ability,
                    &TargetFilter::ParentTarget,
                ) == crate::game::targeting::EventReferentBinding::Unfindable =>
        {
            None
        }
        TargetFilter::ParentTarget => targets
            .first()
            .map(|target| match target {
                TargetRef::Object(id) => AttachTarget::Object(*id),
                TargetRef::Player(id) => AttachTarget::Player(*id),
            })
            .or_else(|| {
                // CR 603.2 + CR 608.2c + CR 701.3a: Event-subject return Auras
                // ("return this … attached to that creature" — Dragon Breath,
                // Smoke Shroud) bind ParentTarget to the trigger-event referent
                // (entering creature), not the Aura's prior host.
                crate::game::targeting::affected_event_context_target(
                    state,
                    ability,
                    &TargetFilter::ParentTarget,
                )
                .map(|target| match target {
                    TargetRef::Object(id) => AttachTarget::Object(id),
                    TargetRef::Player(id) => AttachTarget::Player(id),
                })
            })
            .or_else(|| {
                // CR 303.4b + CR 608.2c: Aura search-put "attached to that/enchanted
                // player" binds ParentTarget to the source's enchanted host when no
                // player target was chosen at trigger placement (Curse of Misfortunes).
                crate::game::targeting::resolve_event_context_target(
                    state,
                    &TargetFilter::AttachedTo,
                    ability.source_id,
                )
                .map(|target| match target {
                    TargetRef::Object(id) => AttachTarget::Object(id),
                    TargetRef::Player(id) => AttachTarget::Player(id),
                })
            }),
        TargetFilter::Any => {
            let source = state.objects.get(&ability.source_id)?;
            if source
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Aura")
            {
                source.attached_to
            } else {
                Some(AttachTarget::Object(ability.source_id))
            }
        }
        TargetFilter::TriggeringSource | TargetFilter::AttachedTo => {
            crate::game::targeting::affected_event_context_target(state, ability, target).map(
                |target| match target {
                    TargetRef::Object(id) => AttachTarget::Object(id),
                    TargetRef::Player(id) => AttachTarget::Player(id),
                },
            )
        }
        TargetFilter::Player => targets
            .iter()
            .filter_map(|target| match target {
                TargetRef::Player(id) => Some(AttachTarget::Player(*id)),
                _ => None,
            })
            .next(),
        TargetFilter::Typed(tf)
            if tf
                .type_filters
                .iter()
                .any(|f| matches!(f, TypeFilter::Creature)) =>
        {
            targets
                .iter()
                .filter_map(|target| match target {
                    TargetRef::Object(id) => Some(AttachTarget::Object(*id)),
                    _ => None,
                })
                .next()
        }
        // Typed "target creature/player" hosts (Arachnus Spinner, Curse tutors)
        // resolve from the ability's chosen targets carried through search.
        _ => targets
            .iter()
            .map(|target| match target {
                TargetRef::Object(id) => AttachTarget::Object(*id),
                TargetRef::Player(id) => AttachTarget::Player(*id),
            })
            .next(),
    }
}

/// CR 303.4f: Resolve the attach host for a search continuation using the
/// chain's current target provenance (before found-card ids replace them).
pub(crate) fn resolve_search_continuation_attach_host(
    state: &GameState,
    chain: &ResolvedAbility,
) -> Option<AttachTarget> {
    let mut cursor = Some(chain);
    while let Some(ability) = cursor {
        if let Some(host) = resolve_forward_result_search_attach_host(state, ability).bound() {
            return Some(host);
        }
        cursor = ability.sub_ability.as_deref();
    }
    None
}

/// CR 701.24a: Shuffle a player's library using the game's seeded RNG.
/// Reusable helper for auto-shuffle after zone moves to Library.
pub fn shuffle_library(state: &mut GameState, player: PlayerId, events: &mut Vec<GameEvent>) {
    crate::game::library::resolve_and_apply_library_shuffle(state, player, events)
        .expect("library auto-shuffle player must exist");
}

/// CR 608.2c: For a `TrackedSet` / `TrackedSetFiltered` target, resolve the
/// zones its members currently occupy. Tracked sets are not zone-constrained —
/// milled cards land in the graveyard, revealed cards stay in the library/hand
/// — so a `ChangeZone` selecting "from among" such a set must scan the
/// members' actual zones, not the battlefield default.
///
/// CR 731.3c: the reader scans the zones of what its membership predicate
/// accepts, so the components of a merged permanent the producer moved are
/// scanned too ([`crate::game::merge::tracked_set_found_objects`]); `reader`
/// carries the D7 provenance. A `None` reader scans raw members only.
///
/// The `TrackedSetId(0)` sentinel resolves through the same chain-first binding
/// authority as `matches_target_filter`. Returns `None` when the filter is not
/// tracked-set-backed or the set is empty/unbound.
fn tracked_set_member_zones(
    state: &GameState,
    filter: &TargetFilter,
    reader: Option<&ResolvedAbility>,
) -> Option<Vec<Zone>> {
    let filter = crate::game::targeting::resolve_tracked_set_sentinel(state, filter.clone());
    let (id, caused_by) = match &filter {
        TargetFilter::TrackedSet { id } => (*id, None),
        TargetFilter::TrackedSetFiltered { id, caused_by, .. } => (*id, caused_by.as_ref()),
        _ => return None,
    };
    let zones = crate::game::merge::tracked_set_found_objects(state, id, reader, caused_by)
        .iter()
        .filter_map(|obj_id| state.objects.get(obj_id).map(|obj| obj.zone))
        .fold(Vec::new(), |mut zones, zone| {
            if !zones.contains(&zone) {
                zones.push(zone);
            }
            zones
        });
    (!zones.is_empty()).then_some(zones)
}

/// Returns the zones scanned by a `ChangeZoneAll` before its target is resolved.
/// Kept shared with compatibility validation so an archived mass-order prompt
/// cannot admit cards from a zone the original producer would not have scanned.
///
/// No reader: no D7 provenance, so raw members (E3). The compatibility
/// validator is that caller.
pub(crate) fn change_zone_all_origin_zones(
    state: &GameState,
    origin: Option<Zone>,
    target: &TargetFilter,
) -> Vec<Zone> {
    change_zone_all_origin_zones_for_reader(state, origin, target, None)
}

/// [`change_zone_all_origin_zones`] for the resolving `reader`, which carries the
/// CR 731.3c provenance that lets a merged permanent's components be scanned.
pub(crate) fn change_zone_all_origin_zones_for_reader(
    state: &GameState,
    origin: Option<Zone>,
    target: &TargetFilter,
    reader: Option<&ResolvedAbility>,
) -> Vec<Zone> {
    let extracted = target.extract_zones();
    if !extracted.is_empty() {
        extracted
    } else if let Some(origin) = origin {
        vec![origin]
    } else if let Some(zones) = tracked_set_member_zones(state, target, reader) {
        zones
    } else {
        vec![Zone::Battlefield]
    }
}

pub(crate) fn change_zone_all_player_scope(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
) -> Option<PlayerId> {
    match target_filter {
        TargetFilter::Controller => Some(ability.controller),
        TargetFilter::Owner => {
            crate::game::targeting::resolve_effect_player_ref(state, ability, target_filter)
        }
        TargetFilter::Player => ability
            .targets
            .iter()
            .find_map(|target| match target {
                TargetRef::Player(player) => Some(*player),
                _ => None,
            })
            .or(Some(ability.controller)),
        TargetFilter::ParentTarget => ability.targets.iter().find_map(|target| match target {
            TargetRef::Player(player) => Some(*player),
            _ => None,
        }),
        // CR 608.2c: "that player" names the player an earlier instruction of this ability declared.
        TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        | TargetFilter::DeclaredPlayer { .. } => {
            crate::game::targeting::resolve_effect_player_ref(state, ability, target_filter)
        }
        TargetFilter::ScopedPlayer => {
            crate::game::targeting::resolve_effect_player_ref(state, ability, target_filter)
                .or(Some(ability.controller))
        }
        _ => None,
    }
}

pub(crate) fn change_zone_all_player_scope_member_matches(
    object: &crate::game::game_object::GameObject,
    player: PlayerId,
    origin_zones: &[Zone],
) -> bool {
    origin_zones.contains(&object.zone)
        // CR 108.2 + CR 109.1: a player-scoped mass move ("all cards you own
        // in exile") ranges over cards; the CR 723.3c retained prepare copy is
        // not one. Battlefield tokens stay members (CR 110.1, CR 111.1).
        && object.is_card_population_member()
        && if object.zone == Zone::Battlefield {
            object.controller == player
        } else {
            object.owner == player
        }
}

/// CR 400.7 + CR 603.7c: A delayed tracked-set move retains an object-anaphor
/// member predicate until its creation-time pin has been recorded. At firing,
/// bind that predicate to the stored referent before the mass scan: the object
/// has already become the immediate exile successor of the pin, so the generic
/// `ParentTarget` matcher correctly rejects it as stale.
fn bind_delayed_parent_target_filter(
    filter: &TargetFilter,
    parent_targets: &[TargetRef],
) -> TargetFilter {
    match filter {
        TargetFilter::ParentTarget | TargetFilter::ParentTargetSlot { .. } => {
            super::delayed_trigger::concrete_parent_target_filter(filter, parent_targets)
        }
        TargetFilter::TrackedSetFiltered {
            id,
            filter,
            caused_by,
        } => TargetFilter::TrackedSetFiltered {
            id: *id,
            filter: Box::new(bind_delayed_parent_target_filter(filter, parent_targets)),
            caused_by: *caused_by,
        },
        TargetFilter::And { filters } => TargetFilter::And {
            filters: filters
                .iter()
                .map(|filter| bind_delayed_parent_target_filter(filter, parent_targets))
                .collect(),
        },
        TargetFilter::Or { filters } => TargetFilter::Or {
            filters: filters
                .iter()
                .map(|filter| bind_delayed_parent_target_filter(filter, parent_targets))
                .collect(),
        },
        TargetFilter::Not { filter } => TargetFilter::Not {
            filter: Box::new(bind_delayed_parent_target_filter(filter, parent_targets)),
        },
        _ => filter.clone(),
    }
}

/// CR 400.7 + CR 603.7c: A delayed Exile → Battlefield return follows the
/// parent ability's own exile move. Its creation-time target pin is therefore
/// one incarnation behind the expected exile object; a later zone change creates
/// a further incarnation which must not be returned.
fn target_pin_is_current_or_delayed_exile_successor(
    state: &GameState,
    ability: &ResolvedAbility,
    object_id: ObjectId,
) -> bool {
    ability
        .target_incarnations
        .iter()
        .find(|pin| pin.object_id == object_id)
        .is_none_or(|pin| {
            pin.is_current(state)
                || state.objects.get(&object_id).is_some_and(|object| {
                    pin.incarnation.checked_add(1) == Some(object.incarnation)
                })
        })
}

/// CR 400.7 + CR 603.7c: A delayed tracked-set move must validate its
/// incarnation pins when a nested set member filter names the creation-time
/// parent object. The anaphor walk is the shared recursive authority.
fn tracked_set_filter_names_parent_object(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::TrackedSetFiltered { filter, .. } => {
            super::delayed_trigger::filter_refs_parent_object_anaphor(filter)
        }
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().any(tracked_set_filter_names_parent_object)
        }
        TargetFilter::Not { filter } => tracked_set_filter_names_parent_object(filter),
        _ => false,
    }
}

/// CR 110.2a: Resolve the optional `enters_under` controller override to a
/// concrete `PlayerId` for any battlefield-entry effect. Shared by `ChangeZone`,
/// `ChangeZoneAll`, and `Manifest` so every entry path resolves the reference
/// through the single canonical `ControllerRef` authority (`controller_ref_player`).
pub(crate) fn resolve_enters_under_player(
    state: &GameState,
    ability: &ResolvedAbility,
    effect_name: &str,
    enters_under: Option<&ControllerRef>,
) -> Result<Option<PlayerId>, EffectError> {
    // CR 110.2a: Resolve the controller-override reference to a concrete
    // `PlayerId` exactly once at the resolver boundary, then carry it through
    // zone movement. Delegates to the canonical `ControllerRef` resolver so
    // every player reference resolves consistently: `You` (and the per-iteration
    // controller under `player_scope`), `ScopedPlayer` ("each player … under
    // their control"), `TargetPlayer` ("under target player's control"),
    // `ParentTargetController`, etc. `None` keeps the default (owner's control).
    match enters_under {
        None => Ok(None),
        Some(cref) => crate::game::filter::controller_ref_player(
            state,
            ability.source_id,
            Some(ability.controller),
            Some(ability),
            cref,
        )
        .map(Some)
        .ok_or_else(|| {
            EffectError::InvalidParam(format!(
                "CR 110.2a: {effect_name}.enters_under = {cref:?} could not be \
                 resolved to a concrete controller in this context"
            ))
        }),
    }
}

/// CR 609.3 + CR 402.3: a mandatory, rider-free hand pick takes what exists.
///
/// The printed hand class ("target opponent exiles two cards from their hand")
/// lets its owner choose from however many cards the hand holds; a one-card
/// hand still exiles that card (Aim for the Head, Vessel of Malignity, Witness
/// the End rulings). This predicate is scoped to that mandatory, rider-free
/// hand-origin exile only. A graveyard origin, an optional pick, an
/// `optional_for` fan-out, and a rider that reads the pick's own outcome are
/// outside this change's scope and keep their prior behavior unchanged; saying
/// nothing about whether that behavior is right. (Egon, God of Death's counted
/// graveyard exile is a resolution cost, CR 118.12 + CR 118.3, not evidence
/// about ordinary graveyard-zone moves.)
fn hand_pick_takes_what_exists(ability: &ResolvedAbility) -> bool {
    if !matches!(
        &ability.effect,
        Effect::ChangeZone {
            origin: Some(Zone::Hand),
            destination: Zone::Exile,
            ..
        }
    ) || ability.optional
        || ability.optional_for.is_some()
    {
        return false;
    }
    let mut rider = ability.sub_ability.as_deref();
    while let Some(node) = rider {
        if node.condition.as_ref().is_some_and(reads_preceding_outcome) {
            return false;
        }
        rider = node.sub_ability.as_deref();
    }
    true
}

/// CR 608.2c: "if you do" / "if you can't" riders gate on what the pick
/// actually performed, so the pick's count cannot be clamped beneath them.
fn reads_preceding_outcome(condition: &AbilityCondition) -> bool {
    crate::types::ability::condition_depends_on_effect_performed(condition)
        || matches!(
            condition,
            AbilityCondition::Not { condition }
                if matches!(condition.as_ref(), AbilityCondition::ZoneChangedThisWay { .. })
        )
}

/// CR 608.2c: Resolution-time choices use the resolved legal-cardinality bounds
/// of the instruction, including a successful zero-card choice.
fn resolution_choice_cardinality(
    state: &GameState,
    ability: &ResolvedAbility,
    eligible_count: usize,
    up_to: bool,
) -> (usize, usize, bool) {
    // CR 609.3: a mandatory, rider-free hand pick resolves its count against
    // the hand's own population, so a short hand takes what exists instead of
    // erroring out of `resolve_multi_target_bounds`. An unbound quantity (X, a
    // named choice) keeps the ladder below.
    if hand_pick_takes_what_exists(ability) {
        if let Some(spec) = ability.multi_target.as_ref() {
            if let Ok(bounds) = crate::game::ability_utils::resolve_multi_target_bounds(
                state,
                ability,
                spec,
                usize::MAX,
            ) {
                return (
                    bounds.max.min(eligible_count),
                    bounds.min.min(eligible_count),
                    bounds.min != bounds.max,
                );
            }
        }
    }

    let Some(spec) = ability.multi_target.as_ref() else {
        // CR 608.2d: the singular return from a settled instruction result
        // requires choosing one card when a legal card is available.
        let min_count = usize::from(ability.reads_return_result.is_some() && !up_to);
        return (1, min_count, up_to);
    };

    match crate::game::ability_utils::resolve_multi_target_bounds(
        state,
        ability,
        spec,
        eligible_count,
    ) {
        Ok(bounds)
            if bounds.max == 0
                || matches!(ability.target_choice_timing, TargetChoiceTiming::Resolution) =>
        {
            (bounds.max, bounds.min, bounds.min != bounds.max)
        }
        Ok(_) => (1, 0, up_to),
        Err(_) if matches!(ability.target_choice_timing, TargetChoiceTiming::Resolution) => {
            (0, 0, up_to)
        }
        Err(_) => (1, 0, up_to),
    }
}

/// CR 118.3 + CR 608.2d: the fewest objects a resolution-time zone pick must
/// take, whatever the zone holds ("exile two cards from your graveyard" is 2
/// over an empty graveyard). `None` while the count waits on an unannounced X.
fn resolution_pick_required_min(state: &GameState, ability: &ResolvedAbility) -> Option<usize> {
    let Some(spec) = ability.multi_target.as_ref() else {
        return Some(1);
    };
    crate::game::ability_utils::resolve_multi_target_bounds(state, ability, spec, usize::MAX)
        .ok()
        .map(|bounds| bounds.min)
}

fn resolution_zone_candidates(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    filter_controller: PlayerId,
    scan_zones: &[Zone],
    destination: Zone,
) -> Vec<ObjectId> {
    let ctx = crate::game::filter::FilterContext::from_ability_with_controller(
        ability,
        filter_controller,
    );
    // CR 607.2a: a pile filter's direct `ExiledBySource` membership reads the link store once for this scan, not per candidate.
    let pile = crate::game::filter::scan_linked_pile(state, target_filter, &ctx);
    let ctx = ctx.scoped_to(&pile);
    let terminal_shuffle_move = matches!(
        ability.effect,
        Effect::ChangeZone {
            destination: Zone::Library,
            library_shuffle: LibraryShuffleMode::TerminalShuffle,
            ..
        }
    );
    let recorded_arrivals = ability
        .reads_return_result
        .as_ref()
        .map(|(result_id, spec)| {
            let crate::types::ability::InstructionResultRead::ZoneChanges(spec) = spec else {
                return &[][..];
            };
            if spec.destination != Zone::Graveyard || spec.recipient != ControllerRef::You {
                return &[][..];
            }
            state
                .active_return_result_occurrence
                .and_then(|id| state.return_result_frames.get(&id))
                .and_then(|frame| frame.get(result_id))
                .and_then(crate::types::game_state::InstructionResult::zone_changes)
                .unwrap_or_default()
        });
    state
        .objects
        .iter()
        .filter(|(id, object)| {
            scan_zones.contains(&object.zone)
                && !object.is_emblem
                // CR 108.2 + CR 109.1: a zone scan chooses among the cards in
                // the zone; the CR 723.3c retained prepare copy is not one.
                && object.is_card_population_member()
                // CR 731.2: a merged component is part of one permanent, not a
                // permanent the player can choose by itself.
                // Applied to the move component of a terminal shuffle, whose
                // chosen merged permanent this branch delivers whole; every
                // other scan keeps the merge-base population (#10759).
                && !(terminal_shuffle_move && state.is_absorbed_merge_component(**id))
                // CR 108.2 + CR 400.3 + CR 400.7j + CR 608.2d: a return
                // referring to this instruction's arrivals chooses a real card
                // still in the controller's graveyard at its recorded identity.
                && recorded_arrivals.is_none_or(|records| {
                    object.is_represented_by_a_card()
                        && state.object_in_players_zone(object, Zone::Graveyard, ability.controller)
                        && records.iter().any(|record| {
                            record.object_id == **id
                                && (record.from_zone == Some(Zone::Battlefield)
                                    // CR 731.3c: an absorbed component arrives
                                    // without a separate battlefield departure.
                                    || (record.from_zone.is_none()
                                        && object.split_from_merge_survivor.is_some()))
                                && record.to_zone == Zone::Graveyard
                                && record.arrival.owner == ability.controller
                                && record.recorded_zone_change_successor()
                                    == Some(ObjectIncarnationRef::from_object(object))
                        })
                })
                && crate::game::filter::matches_target_filter_for_zone(
                    state,
                    **id,
                    object.zone,
                    target_filter,
                    &ctx,
                )
        })
        .filter(|(id, object)| {
            destination != Zone::Exile
                || !crate::game::static_abilities::triggered_cause_sacrifice_or_exile_muzzled(
                    state,
                    ability,
                    **id,
                    object.controller,
                )
        })
        .map(|(id, _)| *id)
        .collect()
}

/// CR 608.2c: the player who performs this zone move — the instruction's own
/// subject, carried by the parser as the effect's `actor` ("that player exiles
/// a card from their hand", "target player exiles all land cards from their
/// graveyard"), else the controller of the spell or ability. The answer never
/// depends on whose objects or zone the filter names: "exile a nonland card
/// from their library at random" (Rahilda, Wanted Cutthroat) has no subject
/// and is the controller's exile. A named subject that resolves to no player
/// (an announced player slot that is authoritatively empty) leaves the
/// controller as the performer of whatever the filter still moves.
/// `LibraryPlayer` is the library owner's role; the zone move parsed with it
/// (a SearchFound searcher's exile) is delivered by the found-card binder, and
/// here it reads as `filter_controller`, the player whose zone the move reads.
fn instruction_performer(
    state: &GameState,
    ability: &ResolvedAbility,
    filter_controller: PlayerId,
) -> PlayerId {
    use crate::types::ability::LibraryInstructionActor;
    let actor = match &ability.effect {
        Effect::ChangeZone { actor, .. } | Effect::ChangeZoneAll { actor, .. } => actor,
        _ => return ability.controller,
    };
    match actor {
        LibraryInstructionActor::Controller => ability.controller,
        LibraryInstructionActor::LibraryPlayer => filter_controller,
        LibraryInstructionActor::Player { player } => {
            object_derived_performer(state, ability, player)
                .or_else(|| super::resolve_player_for_context_ref(state, ability, player))
                .unwrap_or(ability.controller)
        }
    }
}

/// CR 608.2c + CR 109.4: "its controller exiles it" names the controller of
/// the parent OBJECT. When the instruction's targets hold an object, that
/// object decides, wherever it sits in the list: a member-driven loop binds
/// each iteration's member as an object occurrence beside any independently
/// announced player target, and that player must not answer for the member's
/// controller. `None` when no object is bound (the reference then names the
/// announced player, as before), for an authoritatively empty announcement
/// (CR 608.2b), and for every other reference.
fn object_derived_performer(
    state: &GameState,
    ability: &ResolvedAbility,
    player: &TargetFilter,
) -> Option<PlayerId> {
    if !matches!(player, TargetFilter::ParentTargetController)
        || ability.has_authoritative_empty_binding()
    {
        return None;
    }
    ability.targets.iter().find_map(|target| match target {
        TargetRef::Object(id) => {
            crate::game::ability_utils::last_known_permanent_controller(state, *id)
        }
        TargetRef::Player(_) => None,
    })
}

/// CR 608.2d + CR 701.13a: report whether this exact optional-for-any-player
/// graveyard-exile instruction lacks enough legal cards for its exact
/// resolution-time selection. Adjacent ChangeZone shapes return `None` so the
/// ordinary optional-effect path retains authority over them.
pub(crate) fn exact_scoped_graveyard_exile_is_infeasible(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<bool> {
    let Effect::ChangeZone {
        origin: Some(Zone::Graveyard),
        destination: Zone::Exile,
        target:
            TargetFilter::Typed(TypedFilter {
                type_filters,
                controller: None,
                properties,
            }),
        up_to: false,
        ..
    } = &ability.effect
    else {
        return None;
    };
    let spec = ability.multi_target.as_ref()?;
    let max = spec.max.as_ref()?;
    let canonical_properties = [
        FilterProp::Owned {
            controller: ControllerRef::ScopedPlayer,
        },
        FilterProp::InZone {
            zone: Zone::Graveyard,
        },
    ];
    if !ability.optional
        || ability.optional_for != Some(OpponentMayScope::AnyPlayer)
        || ability
            .targets
            .iter()
            .any(|target| matches!(target, TargetRef::Object(_)))
        || ability.target_choice_timing != TargetChoiceTiming::Resolution
        || !type_filters.contains(&TypeFilter::Card)
        || properties.as_slice() != canonical_properties
        || max != &spec.min
    {
        return None;
    }

    let target_filter = match &ability.effect {
        Effect::ChangeZone { target, .. } => target,
        _ => unreachable!("shape matched above"),
    };
    let filter_controller =
        crate::game::effects::controller_for_relative_filter(state, ability, target_filter);
    let candidates = resolution_zone_candidates(
        state,
        ability,
        target_filter,
        filter_controller,
        &[Zone::Graveyard],
        Zone::Exile,
    );
    Some(
        crate::game::ability_utils::resolve_multi_target_bounds(
            state,
            ability,
            spec,
            candidates.len(),
        )
        .is_err(),
    )
}

/// CR 608.2d + CR 400.7: an ordinary-optional exact graveyard exile ("that
/// player may exile a card from their graveyard", Web of Inertia) is
/// impossible when no eligible card exists — the typed move names a graveyard
/// population, and an exact selection from an empty set cannot be performed.
/// Sibling of [`exact_scoped_graveyard_exile_is_infeasible`], which serves the
/// `optional_for: AnyPlayer` fan-out shape; this one serves the single-prompt
/// shape (`multi_target: None`, exact-1, non-`up_to`) with any typed filter.
/// Untargeted moves only: bound targets keep today's behavior under the
/// targeting/fizzle machinery. Returns `false` (feasible) for shapes outside
/// the gate or with a candidate in hand.
pub(crate) fn optional_exact_graveyard_exile_is_infeasible(
    state: &GameState,
    ability: &ResolvedAbility,
) -> bool {
    let Effect::ChangeZone {
        origin: Some(Zone::Graveyard),
        destination: Zone::Exile,
        target: TargetFilter::Typed { .. },
        up_to: false,
        ..
    } = &ability.effect
    else {
        return false;
    };
    if !ability.optional || ability.multi_target.is_some() || !ability.targets.is_empty() {
        return false;
    }
    let target_filter = match &ability.effect {
        Effect::ChangeZone { target, .. } => target,
        _ => unreachable!("shape matched above"),
    };
    let filter_controller =
        crate::game::effects::controller_for_relative_filter(state, ability, target_filter);
    let candidates = resolution_zone_candidates(
        state,
        ability,
        target_filter,
        filter_controller,
        &[Zone::Graveyard],
        Zone::Exile,
    );
    candidates.is_empty()
}

/// CR 608.2c + CR 603.2c: the committed source-exile continuation of a counted
/// zone pick — "you may exile this spell and four cards named Sphinx's Approach
/// from your graveyard" (Sphinx's Approach, Dragon's Approach). The printed pair
/// is ONE simultaneous action (CR 608.2f); the pick owns the instruction and
/// gathers the selection first, and its replacement-aware delivery also carries
/// the source so both halves settle as one logical zone-change event
/// (CR 603.2c). Returns the source object to include in the pick's batch.
///
/// The paused continuation carries the NEXT instruction, so the detection reads
/// the chain root: a `ContinuationStep` self-exile to exile with no condition,
/// no cardinality and no optionality of its own. A follow-up sentence would be
/// a `SequentialSibling` and is therefore never absorbed.
pub(crate) fn absorbed_self_move_member(ability: &ResolvedAbility) -> Option<ObjectId> {
    is_committed_source_exile_continuation(ability).then_some(ability.source_id)
}

/// CR 608.2c + CR 118.12: a `ContinuationStep` self-exile with no condition and
/// no optionality of its own is part of the optional instruction above it, so
/// accepting that instruction commits it. Shared by the pick-resume absorption
/// and the conjunction head that revalidates the source at acceptance.
pub(crate) fn is_committed_source_exile_continuation(ability: &ResolvedAbility) -> bool {
    let Effect::ChangeZone {
        destination: Zone::Exile,
        target: TargetFilter::SelfRef,
        ..
    } = &ability.effect
    else {
        return false;
    };
    ability.multi_target.is_none()
        && ability.condition.is_none()
        && !ability.optional
        && ability.sub_link == crate::types::ability::SubAbilityLink::ContinuationStep
}

// PLAN §7 Phase A: the zone-change pipeline (result enums, delivery tail,
// `execute_zone_move`, `deliver_replaced_zone_change`) now lives in
// `crate::game::zone_pipeline`. These shims keep every existing
// `change_zone::{...}` caller compiling unchanged with zero behavior change.
pub(crate) use crate::game::zone_pipeline::{
    apply_zone_delivery_tail, deliver_replaced_zone_change, execute_zone_move, ZoneDeliveryResult,
    ZoneMoveResult,
};

/// Records the identity/proposal boundary before an Aura or copy-target prompt
/// returns control after delivery. Replacement-ordering pauses replace this
/// anticipated event with the authoritative `PendingReplacement` proposal.
pub(crate) fn anticipated_zone_change_delivery(
    state: &GameState,
    object_id: ObjectId,
    destination: Zone,
    source_id: ObjectId,
    face_down_in_exile: crate::types::ability::ExileConcealment,
) -> Option<PendingZoneChangeDelivery> {
    let object = state.objects.get(&object_id)?;
    // CR 701.20b + CR 400.6: In-library reorders are not moves between zones;
    // they construct no zone-change proposal.
    if object.zone == Zone::Library && destination == Zone::Library {
        return None;
    }
    let mut expected_event =
        ProposedEvent::zone_change(object_id, object.zone, destination, Some(source_id));
    if let ProposedEvent::ZoneChange {
        face_down_in_exile: conceal,
        ..
    } = &mut expected_event
    {
        *conceal = face_down_in_exile;
    }
    Some(PendingZoneChangeDelivery::new(
        ObjectIncarnationRef::from_object(object),
        expected_event,
    ))
}

fn target_filter_contains_self_ref(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::SelfRef => true,
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().any(target_filter_contains_self_ref)
        }
        _ => false,
    }
}

pub(super) fn publish_finalized_owner_library_subjects(
    state: &mut GameState,
    ability: &ResolvedAbility,
    objects: &[ObjectId],
) {
    let mut participants = super::prospective_subject_participants(state, ability, objects);
    // CR 701.24c + CR 400.3: a compound "this creature and target …" move can
    // resolve after the source has left. The source object is then absent from
    // the moved set, but its owner is still an affected owner and must be
    // captured for the terminal shuffle.
    if matches!(
        &ability.effect,
        Effect::ChangeZone {
            destination: Zone::Library,
            target,
            ..
        } if target_filter_contains_self_ref(target)
    ) {
        if let Some(owner) = super::source_owner(state, ability) {
            participants.push(owner);
        }
    }
    participants.sort_unstable();
    participants.dedup();
    super::publish_tracked_set_for_resolution(
        state,
        ability,
        super::TrackedSetPublicationInput::FinalizedSubjects {
            objects,
            participants: &participants,
        },
    );
}

/// Move target objects between zones.
/// CR 610.3 + CR 610.3a + CR 610.3b: True when the "until" event bounding THIS
/// node's own zone change (`ResolvedAbility::bounded_zone_change_event`) already
/// occurred — latched on this node after the ability was put onto the stack
/// (activated) or triggered (triggered), or emitted earlier in this same
/// resolution. The initial one-shot move then does not happen. Shared by
/// the single-object and mass resolvers so each bounded node refuses on its own
/// latch.
pub(crate) fn until_event_already_occurred(
    state: &GameState,
    ability: &ResolvedAbility,
    events: &[GameEvent],
) -> bool {
    let Some(duration_event) = ability.bounded_zone_change_event() else {
        return false;
    };
    ability.context.duration_events.contains(&duration_event)
        || events.iter().any(|event| {
            crate::game::engine::duration_event_matches(
                state,
                ability.source_id,
                ability
                    .trigger_source
                    .as_ref()
                    .map(|source| source.identity.reference),
                ability.controller,
                duration_event,
                event,
            )
        })
}

/// CR 400.7 + CR 603.2: the zone a move expects its object to be in — the
/// effect's origin, or for an event referent the zone the trigger event put it
/// in.
fn expected_move_origin(
    state: &GameState,
    origin: Option<Zone>,
    target_filter: &TargetFilter,
) -> Option<Zone> {
    if origin.is_some() || !matches!(target_filter, TargetFilter::TriggeringSource) {
        return origin;
    }
    state
        .current_trigger_event
        .as_ref()
        .and_then(|event| match event {
            GameEvent::ZoneChanged { to, .. } => Some(*to),
            // CR 701.17c: the milled card is in "the zone it moved to from
            // the library", which is where a "…, then exile it" clause on a
            // mill trigger must move it from.
            GameEvent::Milled { to, .. } => Some(*to),
            _ => None,
        })
}

/// The objects a move acts on: the resolver's subject binding plus, for a
/// returned merged permanent, its component cards, less any that fail the
/// move's own subject gate.
pub(crate) fn bound_move_members(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
) -> Vec<ObjectId> {
    // CR 608.2c + 603.10a: Resolve the subject across self-ref → event-context →
    // chosen-targets, the unified 3-tier dispatch shared by zone-change-style
    // effects whose subject can be the source itself, an event-context
    // referent, or a pre-selected target. See `targeting::resolved_targets`.
    // CR 608.2b: a `ParentTargetSlot` whose target was illegal as the ability
    // resolved moves nothing (Goblin Welder's graveyard artifact card).
    let targeted_objects =
        crate::game::effects::resolved_effect_object_ids(state, ability, target_filter);
    // CR 608.2c + CR 400.7j: an untargeted "them" finds every object this resolution's tracked set holds; nothing is chosen.
    let targeted_objects = match target_filter {
        TargetFilter::TrackedSet { id }
            if targeted_objects.is_empty() && state.chain_tracked_set_id == Some(*id) =>
        {
            state
                .tracked_object_sets
                .get(id)
                .cloned()
                .unwrap_or_default()
        }
        _ => targeted_objects,
    };
    // CR 731.3c: when this effect references the object that just left the
    // battlefield (a flicker/blink's "return it") and that object was a merged
    // permanent's survivor, act on the component cards it split into as well, so
    // the whole pile is moved — not just the survivor. Only a referent whose own
    // departure is recorded expands; a fresh choice (one exiled card) does not.
    let mut members = crate::game::merge::expand_returned_merge_components(
        state,
        ability,
        targeted_objects,
        target_filter,
    );
    if let Some(gate) = super::move_subject_gate(state, ability, target_filter) {
        let ctx = crate::game::filter::FilterContext::from_ability(ability);
        members.retain(|&id| crate::game::filter::matches_target_filter(state, id, gate, &ctx));
    }
    members
}

/// The single per-member test for "this object can no longer undergo the
/// move": [`process_one_zone_move_with_terminal`] leaves such a member where it
/// is, and the optional-move feasibility predicates below read the same test.
pub(crate) fn zone_move_member_cannot_move(
    state: &GameState,
    obj_id: ObjectId,
    expected_origin: Option<Zone>,
) -> bool {
    // CR 400.7 + CR 111.7: An object that has already left the game (a token
    // that ceased to exist via CR 704.5d, or any other object removed from
    // `state.objects` since this effect snapshotted it as a target) cannot
    // undergo a further zone change — skip silently rather than falling
    // through to `move_to_zone`, which assumes the object is live and panics
    // otherwise. A delayed trigger that snapshots `TargetFilter::LastCreated`
    // (e.g. Kari Zev, Skyship Raider's "exile that token at end of combat")
    // is the common path here: the token dies in combat before the delayed
    // trigger fires.
    let Some(object) = state.objects.get(&obj_id) else {
        return true;
    };
    // CR 114.5: Emblems cannot be moved between zones.
    // CR 702.26b: a phased-out permanent is treated as though it doesn't exist,
    // so a zone-change effect cannot move it. The phasing effect itself uses
    // `PhaseOut`/`PhaseIn`, never this boundary. Without this guard Fblthp,
    // Impossibly Lost's "owner shuffles him into their library" would move a
    // phased-out Fblthp off the battlefield even though it cannot be affected.
    // CR 400.7 + CR 603.7c: If an origin zone is specified and the object is
    // no longer in that zone, the zone change is impossible — skip silently.
    object.is_emblem
        || object.is_phased_out_permanent()
        || expected_origin.is_some_and(|zone| object.zone != zone)
}

/// The bound members of an untargeted context-referent move and the zone each
/// is expected to be in, read through the resolver's own binding
/// ([`expected_move_origin`] + [`bound_move_members`]).
fn referent_move_members(
    state: &GameState,
    ability: &ResolvedAbility,
    origin: Option<Zone>,
    target_filter: &TargetFilter,
) -> (Vec<ObjectId>, Option<Zone>) {
    (
        bound_move_members(state, ability, target_filter),
        expected_move_origin(state, origin, target_filter),
    )
}

/// CR 608.2d + CR 400.7: "you may return this card from your graveyard to the
/// battlefield" (`ChangeZone { target: SelfRef }`) is an impossible option once
/// the source can no longer move: it left the zone the move expects (CR 400.7
/// makes it a new object), ceased to exist (CR 111.7), or is an emblem
/// (CR 114.5). An empty binding means the source is no longer the object "~"
/// names — `resolve` moves nothing then (its CR 400.7 `SelfRef` guard) — so it
/// is impossible too. Declining keeps an "If you do" rider from running: that
/// clause checks whether the player chose the move (CR 118.12), and an
/// impossible move can't be chosen (CR 608.2d).
pub(crate) fn optional_self_move_is_infeasible(
    state: &GameState,
    ability: &ResolvedAbility,
    origin: Option<Zone>,
) -> bool {
    let (members, expected_origin) =
        referent_move_members(state, ability, origin, &TargetFilter::SelfRef);
    members
        .into_iter()
        .all(|id| zone_move_member_cannot_move(state, id, expected_origin))
}

/// CR 608.2d + CR 400.7: "you may put that card onto the battlefield" /
/// "you may exile it" on an event referent (`ChangeZone { target:
/// TriggeringSource }`) is an impossible option once every bound object can no
/// longer move — it left the zone the trigger event put it in (or the effect's
/// explicit origin), ceased to exist (CR 111.7), or is an emblem (CR 114.5).
/// Declining keeps an "If you do" rider (Academy Rector's search) from running:
/// that clause checks whether the player chose the move (CR 118.12), and an
/// impossible move can't be chosen (CR 608.2d). An empty binding is impossible
/// only when the referent became a new object (CR 400.7); any other empty
/// binding stays feasible: `resolve` then reaches its untargeted zone-scan path,
/// which this predicate does not model.
pub(crate) fn optional_triggering_source_move_is_infeasible(
    state: &GameState,
    ability: &ResolvedAbility,
    origin: Option<Zone>,
) -> bool {
    // CR 731.3c: a merged permanent's other cards stay movable after its top card
    // became a new object, so the member list decides before findability does.
    let (members, expected_origin) =
        referent_move_members(state, ability, origin, &TargetFilter::TriggeringSource);
    if members.is_empty() {
        return event_referent_unfindable(state, ability, &TargetFilter::TriggeringSource);
    }
    members
        .into_iter()
        .all(|id| zone_move_member_cannot_move(state, id, expected_origin))
}

/// CR 400.7: the event names an object for this event-subject filter, and it has
/// since become a new object (or phased out).
fn event_referent_unfindable(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
) -> bool {
    matches!(
        filter,
        TargetFilter::TriggeringSource | TargetFilter::EventTarget
    ) && crate::game::targeting::resolve_event_referent(state, ability, filter)
        == crate::game::targeting::EventReferentBinding::Unfindable
}

/// The zones an untargeted resolution-time move chooses from, and its eligible
/// objects ([`untargeted_zone_pool`]).
struct UntargetedZonePool {
    scan_zones: Vec<Zone>,
    eligible: Vec<ObjectId>,
    /// CR 608.2d: candidates the battlefield-entry gate withheld from `eligible`.
    withheld: Vec<ObjectId>,
}

/// CR 608.2c: the zones an untargeted resolution-time move chooses from, and its
/// eligible objects. `resolve` reads this list and
/// `optional_zone_pick_is_infeasible` asks [`untargeted_zone_holds`], both
/// over the same candidates and through the same [`battlefield_pick_gate`], so
/// the offer and the move can't disagree.
fn untargeted_zone_pool(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    origin: Option<Zone>,
    destination: Zone,
    filter_controller: PlayerId,
    exile_tracked_set_library_only: bool,
) -> UntargetedZonePool {
    let mut pool = untargeted_zone_candidates(
        state,
        ability,
        target_filter,
        origin,
        destination,
        filter_controller,
        exile_tracked_set_library_only,
    );
    if let Some(mut gate) = battlefield_pick_gate(state, ability, destination) {
        (pool.eligible, pool.withheld) = gate.partition(std::mem::take(&mut pool.eligible));
    }
    pool
}

/// CR 608.2d + CR 303.4g: whether [`untargeted_zone_pool`] holds at least
/// `needed` objects. Stops as soon as it does, and asks the cards that need no
/// battlefield projection first.
fn untargeted_zone_holds(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    origin: Option<Zone>,
    destination: Zone,
    filter_controller: PlayerId,
    needed: usize,
) -> bool {
    let candidates = untargeted_zone_candidates(
        state,
        ability,
        target_filter,
        origin,
        destination,
        filter_controller,
        false,
    )
    .eligible;
    match battlefield_pick_gate(state, ability, destination) {
        Some(mut gate) => gate.admits_at_least(&candidates, needed),
        None => candidates.len() >= needed,
    }
}

/// CR 608.2d + CR 110.2a: the battlefield-entry gate of a pick onto the battlefield.
pub(crate) fn battlefield_pick_gate<'a>(
    state: &'a GameState,
    ability: &'a ResolvedAbility,
    destination: Zone,
) -> Option<crate::game::zone_pipeline::BattlefieldPickGate<'a>> {
    let Effect::ChangeZone {
        enters_under,
        enter_transformed,
        face_down_profile,
        ..
    } = &ability.effect
    else {
        return None;
    };
    (destination == Zone::Battlefield).then(|| {
        crate::game::zone_pipeline::BattlefieldPickGate::new(
            state,
            resolve_enters_under_player(state, ability, "ChangeZone", enters_under.as_ref())
                .ok()
                .flatten(),
            *enter_transformed,
            untargeted_pick_attach_host(state, ability),
        )
        .with_entry(
            ability.source_id,
            face_down_profile.as_ref(),
            crate::game::effects::with_entry_effect(state, ability),
        )
    })
}

/// The scan zones and candidates of [`untargeted_zone_pool`], before the battlefield-entry gate.
fn untargeted_zone_candidates(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    origin: Option<Zone>,
    destination: Zone,
    filter_controller: PlayerId,
    exile_tracked_set_library_only: bool,
) -> UntargetedZonePool {
    // CR 608.2c: A tracked-set filter ("from among the milled cards" / "X
    // cards revealed this way") scopes the selection to a set of objects
    // that may live in any zone. The tracked-set membership is the scope —
    // there is no fixed `InZone` constraint to extract — so derive the scan
    // zone from the members' actual zone rather than defaulting to the
    // battlefield.
    let scan_zones = if exile_tracked_set_library_only {
        vec![Zone::Library]
    } else if let Some(origin) = origin {
        vec![origin]
    } else {
        let extracted = target_filter.extract_zones();
        if !extracted.is_empty() {
            extracted
        } else if let Some(zone) = target_filter.extract_in_zone() {
            vec![zone]
        } else if let Some(zones) = tracked_set_member_zones(state, target_filter, Some(ability)) {
            zones
        } else {
            vec![Zone::Battlefield]
        }
    };
    // Filter-controller override is primary here: when a filter like
    // "creature you control" needs "you" to resolve to the *target* player
    // (not the caster), we pass `filter_controller` explicitly. Include the
    // resolving ability so `Owned { ScopedPlayer }` reads `scoped_player`.
    let eligible = resolution_zone_candidates(
        state,
        ability,
        target_filter,
        filter_controller,
        &scan_zones,
        destination,
    );
    UntargetedZonePool {
        scan_zones,
        eligible,
        withheld: Vec::new(),
    }
}

/// CR 118.12 + CR 118.3 + CR 608.2d: an optional move whose objects the player
/// picks at resolution from a zone ("Then you may exile an artifact or creature
/// card from your hand", Nexus of Becoming) is an impossible option when the
/// zone holds fewer eligible objects than the pick must take ("exile two cards
/// from your graveyard" over one card, Aegis Sculptor). Reads the pool
/// `resolve` chooses from, and the pick's required minimum whatever the zone
/// holds. Bound and referent
/// subjects keep their own arms, an up-to or zero-count pick is always
/// possible, and an `optional_for` fan-out is decided
/// per accepting player (CR 101.4).
pub(crate) fn optional_zone_pick_is_infeasible(
    state: &GameState,
    ability: &ResolvedAbility,
) -> bool {
    // CR 608.2d: an up-to pick may choose zero, so it is never impossible.
    let Effect::ChangeZone {
        origin,
        destination,
        target,
        up_to: false,
        ..
    } = &ability.effect
    else {
        return false;
    };
    // CR 608.2d: only a pick made while the effect is applied is decided here;
    // cast-time targets keep target legality.
    if ability.target_choice_timing != TargetChoiceTiming::Resolution {
        return false;
    }
    // CR 101.4: an `optional_for` fan-out binds "their" zone to each accepting
    // player, so the controller's pool would answer for the wrong player.
    if ability.optional_for.is_some() {
        return false;
    }
    // CR 610.3: the move does not happen once its "until" event occurred, and
    // `resolve` then completes without failing.
    if until_event_already_occurred(state, ability, &[]) {
        return false;
    }
    // CR 400.7: a pinned referent that became a new object affects nothing,
    // and `resolve` then completes without failing.
    if ability.pinned_object_targets_all_stale(state) {
        return false;
    }
    // CR 608.2h + CR 603.2: a triggered ability's pick may read its trigger event
    // (Kodama of the East Tree's "equal or lesser mana value"), and that answer
    // exists only while the effect is applied. Outside its resolution no event is
    // bound, so impossibility can't be proven here.
    if ability.trigger_source.is_some() && state.current_trigger_event.is_none() {
        return false;
    }
    let effective = crate::game::targeting::resolve_tracked_set_sentinel(state, target.clone());
    // Bound and context referents keep their own arms (CR 400.7, CR 608.2b).
    if matches!(
        effective,
        TargetFilter::ParentTarget
            | TargetFilter::SelfRef
            | TargetFilter::TriggeringSource
            | TargetFilter::ParentTargetSlot { .. }
    ) {
        return false;
    }
    let origin = expected_move_origin(state, *origin, &effective);
    // CR 701.23b: `Library`/`None` + `Any` is the fail-to-find put-step
    // continuation, which `resolve` completes as a no-op.
    if (origin == Some(Zone::Library) || origin.is_none()) && matches!(effective, TargetFilter::Any)
    {
        return false;
    }
    // CR 608.2c: an announced or inherited object is moved, not picked.
    if !bound_move_members(state, ability, &effective).is_empty() {
        return false;
    }
    let filter_controller =
        crate::game::effects::controller_for_relative_filter(state, ability, &effective);
    resolution_pick_required_min(state, ability).is_some_and(|min| {
        !untargeted_zone_holds(
            state,
            ability,
            &effective,
            origin,
            *destination,
            filter_controller,
            min,
        )
    })
}

/// CR 400.7 + CR 608.2c: the bound members a referent move ("exile it",
/// `ChangeZone { target: SelfRef | TriggeringSource }`) will actually move,
/// with its destination — read through the resolver's own binding and
/// per-member movability test. `None` for every other effect.
pub(crate) fn referent_move_departures(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<(Vec<ObjectId>, Zone)> {
    let Effect::ChangeZone {
        origin,
        destination,
        target,
        ..
    } = &ability.effect
    else {
        return None;
    };
    if !matches!(
        target,
        TargetFilter::SelfRef | TargetFilter::TriggeringSource
    ) {
        return None;
    }
    let (members, expected_origin) = referent_move_members(state, ability, *origin, target);
    Some((
        members
            .into_iter()
            .filter(|&id| !zone_move_member_cannot_move(state, id, expected_origin))
            .collect(),
        *destination,
    ))
}

// CR 701.24a + CR 701.24d: An explicitly owned terminal Shuffle randomizes the
// delivered set once. Bottom is only a transient delivery position; a printed
// placement remains authoritative, and ordinary library moves keep auto-shuffling.
fn member_library_placement(
    destination: Zone,
    printed_position: Option<LibraryPosition>,
    library_shuffle: LibraryShuffleMode,
) -> Option<LibraryPosition> {
    if destination == Zone::Library
        && printed_position.is_none()
        && matches!(library_shuffle, LibraryShuffleMode::TerminalShuffle)
    {
        Some(LibraryPosition::Bottom)
    } else {
        printed_position
    }
}

/// CR 400.1 + CR 110.1: whether a change's population is battlefield-scoped —
/// the filter carries no explicitly written zone constraint (`TargetFilter::population_zones()`
/// is empty; "permanent" defaults to the battlefield), or names the battlefield
/// alone. A population this move does not read from the battlefield cannot join
/// a battlefield-coordinated joint group.
fn battlefield_scoped_population(target: &TargetFilter) -> bool {
    matches!(
        target.population_zones().as_slice(),
        [] | [Zone::Battlefield]
    )
}

/// CR 603.2c + CR 608.2c: Detect the coordinated same-name mass-exile conjunct —
/// a `ChangeZone` to Exile whose chained sub_ability is the same sentence's
/// "and all other permanents with the same name as that permanent" mass exile
/// (a `ChangeZoneAll` to Exile over `FilterProp::SameNameAsParentTarget`): the
/// targeted move and the conjunct announce and settle as one logical event.
///
/// CR 608.2c: only compatible COORDINATED moves coalesce. Both moves must be
/// battlefield-scoped ([`battlefield_scoped_population`], and no explicit
/// non-battlefield origin) — the conjunct reads "all other permanents", a
/// CR 110.1 battlefield population. A same-name instruction that scans other
/// zones (Eradicate's "search its controller's graveyard, hand, and library for
/// all cards with the same name … and exile them") is an independent later
/// instruction, not the conjunct: it stays on the ordinary `ChangeZoneAll`
/// path, where every member is read through its own origin zone, so its
/// zone-exit triggers and its own trailing instruction (Eradicate's shuffle)
/// keep the written order.
pub(crate) fn same_name_mass_exile_sub(ability: &ResolvedAbility) -> Option<&ResolvedAbility> {
    let sub = ability.sub_ability.as_deref()?;
    let (parent_origin, parent_target) = match &ability.effect {
        Effect::ChangeZone {
            destination: Zone::Exile,
            origin,
            target,
            ..
        } => (*origin, target),
        _ => return None,
    };
    if !battlefield_scoped_population(parent_target)
        || parent_origin.is_some_and(|zone| zone != Zone::Battlefield)
    {
        return None;
    }
    let (sub_origin, sub_target) = match &sub.effect {
        Effect::ChangeZoneAll {
            destination: Zone::Exile,
            origin,
            target,
            ..
        } => (*origin, target),
        _ => return None,
    };
    if !matches!(
        sub_target,
        TargetFilter::Typed(tf) if tf.properties.iter().any(|p| matches!(p, FilterProp::SameNameAsParentTarget))
    ) {
        return None;
    }
    if !battlefield_scoped_population(sub_target)
        || sub_origin.is_some_and(|zone| zone != Zone::Battlefield)
    {
        return None;
    }
    Some(sub)
}

/// CR 608.2c + CR 608.2f: the absorbed complement of a declared partition
/// pair — a stamped mover ("put one of those cards onto the battlefield
/// instead of putting it into your hand") whose sub is a `ParentTarget`
/// ChangeZone to a different destination. The stamp routes delivery; the
/// sub-shape check is the pair's structural guard at the consumer. Mirrors
/// [`same_name_mass_exile_sub`]: the resolver merge and the chain-tail
/// ownership site both read this one predicate, so the absorbed sub never
/// runs as a chain step exactly when the merge delivered it.
pub(crate) fn partition_complement_sub(ability: &ResolvedAbility) -> Option<&ResolvedAbility> {
    if !ability.partition_complement {
        return None;
    }
    let mover_destination = match &ability.effect {
        Effect::ChangeZone { destination, .. } => *destination,
        _ => return None,
    };
    let sub = ability.sub_ability.as_deref()?;
    match &sub.effect {
        Effect::ChangeZone {
            destination,
            target: TargetFilter::ParentTarget,
            ..
        } if *destination != mover_destination => Some(sub),
        _ => None,
    }
}

/// CR 704.5d + CR 608.2c: the staged-batch per-member guard of one
/// partition population, against its own destination with its owning ability
/// (mirror of the uniform staged filter).
fn staged_partition_member_survives(
    state: &GameState,
    owner: &ResolvedAbility,
    member: &ChangeZoneMemberEntry,
    destination: Zone,
) -> bool {
    // CR 704.5d: a token that has ceased to exist has no object to stage.
    if !state.objects.contains_key(&member.object_id) {
        return false;
    }
    if destination != Zone::Exile {
        return true;
    }
    let acting_player = state
        .objects
        .get(&member.object_id)
        .map(|obj| obj.controller)
        .unwrap_or(owner.controller);
    !crate::game::static_abilities::triggered_cause_sacrifice_or_exile_muzzled(
        state,
        owner,
        member.object_id,
        acting_player,
    )
}

/// CR 608.2c + CR 609.3: Load migration for a look-and-split continuation
/// saved before "exile one of them" chose from the looked-at remainder. That
/// save carries the bottom step followed by `ChangeZone { Exile, ParentTarget }`
/// and a bare tracked-set play grant; resumed as is, an exhausted remainder
/// would exile the card put into hand. Rewrite it to the current shape: choose
/// one card from the remainder still in the library, exile it, and grant play
/// only to a card that actually reached exile. Every place a saved chain can
/// wait is covered: a cast still being announced or paid for (each live
/// pending cast), a stack entry not yet resolving (the spell or ability as
/// cast), and a parked continuation. A save paused past the bottom step no
/// longer shows its predecessor and stays on the runtime library redirect in
/// `resolve`.
pub(crate) fn migrate_restored_look_and_split_exile(state: &mut GameState) {
    for owner in state.live_pending_cast_owners() {
        state.edit_pending_cast_at(owner, |pending| {
            migrate_look_and_split_exile_chain(&mut pending.ability);
        });
    }
    let entries: Vec<ObjectId> = state.stack.iter().map(|entry| entry.id).collect();
    for id in entries {
        crate::game::stack::edit_stack_entry(state, id, |entry| {
            if let Some(ability) = entry.ability_mut() {
                migrate_look_and_split_exile_chain(ability);
            }
        });
    }
    for frame in state.resolution_stack.ability_continuations_mut() {
        migrate_look_and_split_exile_chain(&mut frame.pending.chain);
    }
}

fn migrate_look_and_split_exile_chain(node: &mut ResolvedAbility) {
    let is_bottom_of_looked_at_pile = matches!(
        node.effect,
        Effect::PutAtLibraryPosition {
            target: TargetFilter::TrackedSet { .. },
            position: LibraryPosition::Bottom,
            ..
        }
    );
    if is_bottom_of_looked_at_pile {
        if let Some(exile) = node.sub_ability.as_deref_mut() {
            if is_legacy_remainder_exile(exile) {
                let mut exile = node.sub_ability.take().expect("checked above");
                if let Effect::ChangeZone { origin, .. } = &mut exile.effect {
                    *origin = Some(Zone::Library);
                }
                if let Some(Effect::GrantCastingPermission { target, .. }) = exile
                    .sub_ability
                    .as_deref_mut()
                    .map(|grant| &mut grant.effect)
                {
                    *target = TargetFilter::TrackedSetFiltered {
                        id: crate::types::identifiers::TrackedSetId(0),
                        filter: Box::new(TargetFilter::Any),
                        caused_by: Some(crate::types::ability::ThisWayCause::Exiled),
                    };
                }
                let mut choose = (*exile).clone();
                choose.effect = Effect::ChooseFromZone {
                    count: 1,
                    zone: Zone::Library,
                    additional_zones: Vec::new(),
                    zone_owner: Default::default(),
                    filter: Some(TargetFilter::Typed(TypedFilter::default().properties(
                        vec![FilterProp::InZone {
                            zone: Zone::Library,
                        }],
                    ))),
                    chooser: Default::default(),
                    candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Tracked,
                    reciprocal_role: None,
                    gather_role: None,
                    up_to: false,
                    selection: Default::default(),
                    constraint: None,
                };
                choose.sub_ability = Some(exile);
                node.sub_ability = Some(Box::new(choose));
                return;
            }
        }
    }
    if let Some(sub) = node.sub_ability.as_deref_mut() {
        migrate_look_and_split_exile_chain(sub);
    }
}

/// The pre-migration exile step: an origin-less `ParentTarget` exile followed
/// by a play grant over the bare chain set.
fn is_legacy_remainder_exile(exile: &ResolvedAbility) -> bool {
    matches!(
        exile.effect,
        Effect::ChangeZone {
            origin: None,
            destination: Zone::Exile,
            target: TargetFilter::ParentTarget,
            ..
        }
    ) && exile.sub_ability.as_deref().is_some_and(|grant| {
        matches!(
            grant.effect,
            Effect::GrantCastingPermission {
                target: TargetFilter::TrackedSet { .. },
                ..
            }
        )
    })
}

pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<Option<EffectResolutionResult>, EffectError> {
    resolve_with_arrivals(state, ability, events, &mut None, &mut None)
}

pub(super) fn resolve_with_arrivals(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
    arrivals: &mut Option<Vec<crate::types::ability::BattlefieldArrival>>,
    parked_group: &mut Option<crate::types::identifiers::LogicalZoneChangeGroupId>,
) -> Result<Option<EffectResolutionResult>, EffectError> {
    if let Some((result_id, spec)) = &ability.reads_return_result {
        use crate::types::{ability::InstructionResultRead, game_state::InstructionResult};
        let result = state
            .active_return_result_occurrence
            .and_then(|id| state.return_result_frames.get(&id))
            .and_then(|frame| frame.get(result_id));
        let wrong_kind = match spec {
            InstructionResultRead::ZoneChanges(_) => matches!(
                result,
                Some(InstructionResult::Choice(_) | InstructionResult::Amount(_))
            ),
            InstructionResultRead::Choice { .. } => true,
            InstructionResultRead::Amount => matches!(
                result,
                Some(InstructionResult::Choice(_) | InstructionResult::ZoneChanges(_))
            ),
        };
        if wrong_kind {
            return Err(EffectError::InvalidParam(
                "expected a zone-change instruction result".into(),
            ));
        }
    }
    let events_before = events.len();
    let (
        origin,
        dest_zone,
        owner_library,
        effect_enter_transformed,
        enters_under_player,
        effect_enter_tapped,
        effect_enters_attacking,
        up_to,
        effect_enter_with_counters,
        effect_conditional_enter_with_counters,
        face_down_profile,
        effect_enters_modified_if,
        library_shuffle,
    ) = match &ability.effect {
        Effect::ChangeZone {
            origin,
            destination,
            owner_library,
            enter_transformed,
            enters_under,
            enter_tapped,
            enters_attacking,
            up_to,
            enter_with_counters,
            conditional_enter_with_counters,
            face_down_profile,
            enters_modified_if,
            library_shuffle,
            ..
        } => {
            // CR 122.1 + CR 614.1c: Resolve `QuantityExpr` counts to concrete
            // u32 values up front so the zone-move pipeline carries fully-
            // resolved counts (matches the Token resolver pattern at
            // `effects/token.rs:400`).
            let resolved_counters: Vec<(CounterType, u32)> = enter_with_counters
                .iter()
                .map(|(ct, qty)| {
                    let n =
                        crate::game::quantity::resolve_quantity_with_targets(state, qty, ability)
                            .max(0) as u32;
                    (ct.clone(), n)
                })
                .collect();
            // CR 110.2a: Resolve the controller-override `ControllerRef` to a
            // concrete `PlayerId` exactly once at resolver entry, then carry
            // the resolved `Option<PlayerId>` through the iteration ctx and
            // the `EffectZoneChoice` round-trip. This keeps the runtime
            // carrier immune to re-evaluation across an interactive pause
            // and concentrates the `ControllerRef` semantics in one place.
            // Resolved via the canonical `ControllerRef` resolver, so any
            // player reference ("under their/that/target player's control")
            // maps to a concrete controller (CR 110.2a).
            let enters_under_player =
                resolve_enters_under_player(state, ability, "ChangeZone", enters_under.as_ref())?;
            (
                *origin,
                *destination,
                *owner_library,
                *enter_transformed,
                enters_under_player,
                *enter_tapped,
                *enters_attacking,
                *up_to,
                resolved_counters,
                conditional_enter_with_counters.clone(),
                face_down_profile.clone(),
                enters_modified_if.clone(),
                *library_shuffle,
            )
        }
        _ => return Err(EffectError::MissingParam("Destination".to_string())),
    };
    // CR 611.2e + CR 614.12: derived once here, at the instruction's resolver entry, and
    // carried by every route this instruction delivers through (single picks, the
    // `EffectZoneChoice` round-trip, the iteration ctx and its pauses).
    let with_entry_effect = crate::game::effects::with_entry_effect(state, ability);
    let library_placement = member_library_placement(dest_zone, None, library_shuffle);
    // CR 303.4f + CR 303.4i: the attach host the untargeted resolution-time
    // pick delivers with its entry, resolved once here for a lone or random pick (the
    // multi-candidate pause parks the same authority's answer on its own
    // continuation frame, `effects::resolve_chain_body`).
    let pick_attach_host = untargeted_pick_attach_host(state, ability);

    let completed_result = |count| {
        super::this_way_cause_for_zone(dest_zone)
            .map(|cause| EffectResolutionResult { cause, count })
    };

    // CR 608.2b: "target player shuffles target cards from their graveyard"
    // requires the declared player to act, even when the card targets remain legal.
    // Read the same group as the terminal Shuffle before delivering any cards.
    // Only this compound is skipped; the ability chain still reaches independent tails.
    if let Effect::ChangeZone {
        origin: Some(Zone::Graveyard),
        destination: Zone::Library,
        target: TargetFilter::Typed(filter),
        owner_library: false,
        library_shuffle: LibraryShuffleMode::TerminalShuffle,
        ..
    } = &ability.effect
    {
        let actor_unavailable = filter.properties.iter().any(|property| match property {
            FilterProp::Owned {
                controller: ControllerRef::DeclaredPlayer { group },
            } => crate::game::targeting::resolve_live_declared_player(state, ability, *group)
                .is_none(),
            _ => false,
        });
        if actor_unavailable {
            state.last_effect_count = Some(0);
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(completed_result(0));
        }
    }

    // CR 610.3a / CR 610.3b: If the specified event occurred after this ability
    // was put onto the stack (activated) or triggered (triggered) but before its
    // initial one-shot zone change, the object does not move.
    if until_event_already_occurred(state, ability, events) {
        // CR 609.3 + CR 608.2c: nothing moved, so a following "this way"
        // count reads 0 rather than an earlier chain step's count.
        state.last_effect_count = Some(0);
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(completed_result(0));
    }

    let mut origin = origin;

    let parsed_target = match &ability.effect {
        Effect::ChangeZone { target, .. } => target.clone(),
        _ => TargetFilter::Any,
    };
    // CR 608.2c: Resolve the `TrackedSetId(0)` sentinel emitted by the parser
    // for "from among the milled cards" / "X cards revealed this way"
    // continuations to the most recent non-empty tracked set. Done up front so
    // every downstream path (interactive scan, `matches_target_filter`,
    // `tracked_set_member_zones`) sees the bound id — `matches_target_filter`
    // looks the set up by exact id and would otherwise miss the sentinel.
    let mut effective_target_filter =
        crate::game::targeting::resolve_tracked_set_sentinel(state, parsed_target);
    // CR 608.2c: Older look-and-split continuations encode their remainder
    // exile as ParentTarget, which still carries the card put into hand.
    // Preserve their library redirect. Current RevealHand continuations still
    // use the hand-origin fallback for an explicitly chosen hand card.
    let mut exile_tracked_set_library_only = false;
    if let Effect::ChangeZone {
        destination: Zone::Exile,
        ..
    } = &ability.effect
    {
        if matches!(effective_target_filter, TargetFilter::ParentTarget) {
            if let Some(parent) = ability.targets.iter().find_map(|t| match t {
                TargetRef::Object(id) => Some(*id),
                _ => None,
            }) {
                if state
                    .objects
                    .get(&parent)
                    .is_some_and(|obj| obj.zone == Zone::Hand)
                {
                    let tracked_filter = crate::game::targeting::resolve_tracked_set_sentinel(
                        state,
                        TargetFilter::TrackedSet {
                            id: crate::types::identifiers::TrackedSetId(0),
                        },
                    );
                    // Dig tails (Expressive Iteration) keep looked-at cards in a
                    // tracked set with library members — "exile one of them" must
                    // not re-exile the card already put in hand. RevealHand ->
                    // "exile that card" also binds ParentTarget in hand but has
                    // no library members in the tracked set and must exile the
                    // chosen hand card directly.
                    let has_library_member =
                        tracked_set_member_zones(state, &tracked_filter, Some(ability))
                            .is_some_and(|zones| zones.contains(&Zone::Library));
                    if has_library_member {
                        exile_tracked_set_library_only = true;
                        effective_target_filter = tracked_filter;
                    } else if origin.is_none() {
                        origin = Some(Zone::Hand);
                    }
                }
            }
        }
    }
    let target_filter = &effective_target_filter;
    let binding = BoundMoveInputs::resolve(state, ability, origin, target_filter);
    let BoundMoveInputs {
        origin,
        filter_controller,
        performer,
        track_exiled_by_source,
    } = binding;

    // CR 608.2c + CR 609.3 (issue #8798): the immediate parent handed this
    // "that card" move nothing to act on (an ExileTop/Dig on an empty library,
    // an empty ChooseFromZone or reveal-choice). Resolve as a no-op here,
    // before `resolved_targets`, whose unresolved-`ParentTarget` fallback would
    // otherwise bind the ability's own source — an empty-library Tainted Pact
    // would put itself into its controller's hand.
    // CR 701.23b + CR 609.3: a search that found nothing leaves its put step no card to move;
    // the step's inherited targets stay for later controller and owner reads.
    let empty_search_put = ability.parent_target_missing_reason
        == Some(ParentTargetMissingReason::SearchLibrary)
        && ability
            .targets
            .iter()
            .any(|target| matches!(target, TargetRef::Object(_)))
        && match target_filter {
            TargetFilter::Any => matches!(origin, None | Some(Zone::Library)),
            TargetFilter::TrackedSet { .. } => true,
            _ => false,
        };
    // CR 608.2c: the instruction that inherits the put's targets names the same missing card.
    if empty_search_put
        && !ability.forward_result
        && ability
            .sub_ability
            .as_ref()
            .is_some_and(|sub| sub.targets.is_empty() && !sub.has_authoritative_empty_binding())
    {
        state.last_parent_target_missing_reason = ability.parent_target_missing_reason;
    }
    if empty_search_put
        || (matches!(target_filter, TargetFilter::ParentTarget)
            && ability.parent_target_missing_reason.is_some())
    {
        state.last_effect_count = Some(0);
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(completed_result(0));
    }

    let targeted_objects = bound_move_members(state, ability, target_filter);
    let targeted_objects: Vec<ObjectId> = if exile_tracked_set_library_only {
        targeted_objects
            .into_iter()
            .filter(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|obj| obj.zone == Zone::Library)
            })
            .collect()
    } else {
        targeted_objects
    };

    // CR 614.12: the event's effect-carried entry modifications, resolved per
    // member by `resolve_change_zone_member_entry` before any member moves.
    let entry_spec = ChangeZoneEntrySpec {
        entry: EntryGateContext {
            destination: dest_zone,
            controller_override: enters_under_player,
            enter_transformed: effect_enter_transformed,
        },
        source_id: ability.source_id,
        enter_with_counters: &effect_enter_with_counters,
        conditional_enter_with_counters: &effect_conditional_enter_with_counters,
        enter_tapped: effect_enter_tapped,
        enters_attacking: effect_enters_attacking,
        enters_modified_if: effect_enters_modified_if.as_ref(),
    };

    // CR 701.24c-e + CR 400.3: freeze the prospective owner population after
    // target legality is known and before any replacement can redirect a member
    // away from the library. A stale SelfRef still names a known owner (the
    // source's live-or-LKI owner) even when it contributes no movable objects,
    // so the owner's shuffle survives a source that left in response.
    let stale_self_ref_owner = matches!(target_filter, TargetFilter::SelfRef)
        && super::source_owner(state, ability).is_some();
    if !targeted_objects.is_empty() || stale_self_ref_owner {
        publish_finalized_owner_library_subjects(state, ability, &targeted_objects);
    }

    // The card an untargeted instruction moves without a prompt, if any.
    let picked: Option<ObjectId> = if targeted_objects.is_empty() {
        // CR 115.6: "Up to one target" — if the player chose zero targets during
        // targeting, the effect resolves doing nothing. Don't fall through to the
        // untargeted zone-scan path (which is for genuinely untargeted effects like
        // "sacrifice a creature" where the choice happens at resolution).
        // CR 608.2b: Use `targeting_is_optional()` not `optional_targeting`: "up to one"
        // expressed via `multi_target.min = 0` (per-opponent fanout) must also
        // short-circuit here, not reach the zone-scan and spuriously set
        // `cost_payment_failed_flag`.
        // Exception: when `target_choice_timing == Resolution` the player has not
        // yet had a chance to choose — targets are empty by design and the zone-scan
        // path must be reached so `EffectZoneChoice` can be issued.
        //
        // Every early return in this empty-targets block moved nothing, so each
        // stamps `last_effect_count = Some(0)` before returning. CR 609.3: the
        // move did only as much as possible (nothing); CR 608.2c: a following
        // "this way" step (`QuantityRef::PreviousEffectCount`) must read that 0,
        // not inherit a count an earlier chain step left behind.
        if ability.targeting_is_optional()
            && !matches!(ability.target_choice_timing, TargetChoiceTiming::Resolution)
        {
            state.last_effect_count = Some(0);
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(completed_result(0));
        }

        // CR 400.7: SelfRef resolves only to the exact source or, for a departure
        // trigger, its immediate recorded event successor. When no such binding
        // remains (for example, a Warp delayed exile after a blink), the zone-scan
        // fallback must not rediscover a same-id return by raw equality.
        if matches!(target_filter, TargetFilter::SelfRef) && !ability.self_ref_is_current(state) {
            state.last_effect_count = Some(0);
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(completed_result(0));
        }

        // CR 400.7: an event referent that became a new object names nothing; the
        // zone scan below must not rediscover it by raw id.
        if event_referent_unfindable(state, ability, target_filter) {
            state.last_effect_count = Some(0);
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(completed_result(0));
        }

        // CR 400.7: an untargeted "it" whose inferred referent was this ability's own
        // source names nothing once the source changed zones; return before the zone
        // scan, exactly as the SelfRef guard above.
        if crate::game::targeting::inferred_source_referent_is_unbound(
            state,
            ability,
            target_filter,
        ) {
            state.last_effect_count = Some(0);
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(completed_result(0));
        }

        // CR 400.7 + CR 603.7c: a delayed ability whose pinned referent became a
        // new object affects nothing. Return before the untargeted zone-scan
        // below, which must not rediscover a same-id return — the same reason
        // the SelfRef guard above exists. `filter.rs`'s never-match arm makes
        // that scan inert for ParentTarget today; this guard does not rely on
        // that distant `_ => false` arm.
        //
        // Emits EffectResolved first, exactly as the sibling guards in this
        // block do (CR 115.6 optional targeting, CR 400.7 SelfRef, CR 608.2b
        // slot, CR 701.23b fail-to-find): the trigger DID fire and DID resolve
        // (CR 603.7b) — it simply affected nothing, and the game log / event
        // observers / chain machinery must see that.
        if ability.pinned_object_targets_all_stale(state) {
            state.last_effect_count = Some(0);
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(completed_result(0));
        }

        // CR 608.2b: "Illegal targets, if any, won't be affected by parts of a
        // resolving spell's effect for which they're illegal." A slot anaphor
        // names one declared target, never a zone population, so an empty slot
        // (its target illegal as the ability resolved, or its pinned referent
        // gone) moves nothing. Return before the untargeted zone scan below,
        // which would otherwise find nothing only through `filter.rs`'s slot
        // arm and would set `cost_payment_failed_flag` on the way out.
        if matches!(target_filter, TargetFilter::ParentTargetSlot { .. }) {
            state.last_effect_count = Some(0);
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(completed_result(0));
        }

        // CR 608.2b: a non-optional node that announced its own targets on the
        // stack, all of which the legality check removed as it resolved, moves
        // nothing. Its targets were the objects it acts on, so the untargeted
        // zone scan below must not pick other objects in their place ("Return
        // target creature card ..." with that card exiled in response must not
        // return another creature card). Optional nodes returned above.
        if ability.targets.is_empty()
            && !ability.illegal_local_target_slots.is_empty()
            && crate::game::ability_utils::node_has_stack_target_declaration(ability)
        {
            state.last_effect_count = Some(0);
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(completed_result(0));
        }

        // CR 701.23b + CR 401.2: Interactive library-step fail-to-find guard.
        // The parser emits `origin=Library, target=Any` for the put-step of a
        // chain where an earlier interactive step selects the card from the
        // library (SearchLibrary for tutors/fetches, ChooseFromZone for the
        // "look at the top N, choose one" patterns). On success, the relevant
        // choice handler in `engine_resolution_choices` populates
        // `ability.targets` with the chosen card before this handler runs.
        // On fail-to-find (CR 701.23b: a player isn't required to find a card;
        // analogous no-selection outcomes for other interactive steps), targets
        // stay empty and this put-step must no-op so the subsequent sub-ability
        // in the chain (e.g., Shuffle) still runs.
        //
        // The invariant: libraries are hidden zones (CR 401.2), so no untargeted
        // resolution-time zone scan over a library is ever valid — reaching this
        // branch with `Library + Any + empty targets` always means an earlier
        // interactive step completed without producing a selection. Fall-through
        // to the zone-scan below would incorrectly treat `Any` as a wildcard
        // across every library in the game and let the player pick any card.
        // Hand/Graveyard/Exile zone-scan semantics (Show-and-Tell, Regrowth,
        // etc.) are unaffected.
        //
        // CR 701.23a: A multi-zone tutor's put-step carries `origin: None`
        // (the found card may come from graveyard/hand/library, so the move
        // reads the card's actual zone) with `target: Any`. The same fail-to-find
        // no-op applies: empty targets means the search found nothing, so the
        // put-step must do nothing rather than fall through to an `origin=None,
        // Any` battlefield wildcard scan. Untargeted `None + Any` is never a
        // real standalone effect — it only arises as this continuation artifact.
        if (origin == Some(Zone::Library) || origin.is_none())
            && matches!(target_filter, TargetFilter::Any)
        {
            state.last_effect_count = Some(0);
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(completed_result(0));
        }

        // CR 608.2c: the untargeted pick's scan zones and eligible objects, read
        // through the same authority the optional-pick feasibility check reads.
        let UntargetedZonePool {
            scan_zones,
            eligible,
            withheld,
        } = untargeted_zone_pool(
            state,
            ability,
            target_filter,
            origin,
            dest_zone,
            filter_controller,
            exile_tracked_set_library_only,
        );
        let scan_zone = scan_zones[0];
        // CR 701.24d-e: retain an explicitly designated typed player even when
        // the source zone supplies zero eligible cards.
        publish_finalized_owner_library_subjects(state, ability, &[]);

        let (choice_count, min_count, choice_up_to) =
            resolution_choice_cardinality(state, ability, eligible.len(), up_to);

        // CR 115.6 + CR 107.3: an exact-X zone choice with X = 0 affects no
        // cards and must complete without surfacing a one-card choice (Shigeki,
        // Jukai Visionary channel). Zero is a successful resolution, including
        // when the source zone is empty.
        if choice_count == 0 {
            // CR 118.3 + CR 118.12: an accepted option whose exact pick can't be made in
            // full was not paid, so its "If you do" doesn't happen. X = 0 and "up to"
            // picks need no card and still succeed.
            if ability.context.optional_effect_performed
                && !up_to
                && resolution_pick_required_min(state, ability).is_some_and(|min| min > 0)
            {
                state.cost_payment_failed_flag = true;
            }
            state.last_effect_count = Some(0);
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(completed_result(0));
        }

        if eligible.is_empty() {
            if !up_to {
                state.cost_payment_failed_flag = true;
            }
            // CR 608.2c + CR 608.2d + CR 609.3: an "at random" pick with no card produces
            // nothing, so a following "it" has no referent and "you may cast it" is not offered.
            if matches!(ability.target_selection_mode, TargetSelectionMode::Random)
                && ability.targets.is_empty()
            {
                state.last_parent_target_missing_reason =
                    Some(ParentTargetMissingReason::ChooseFromZone);
            }
            state.last_effect_count = Some(0);
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(completed_result(0));
        }

        // CR 608.2c: a card picked at random, or the only eligible one, needs no
        // prompt. It joins the member loop below, so the rest of the instruction
        // follows it as it follows a targeted card.
        let lone_pick = if choice_up_to || choice_count != 1 {
            None
        } else if matches!(ability.target_selection_mode, TargetSelectionMode::Random) {
            let index = state
                .rng
                .draw(RandomDraw::Outcome)
                .random_range(0..eligible.len());
            Some(eligible[index])
        } else if let [only] = eligible.as_slice() {
            Some(*only)
        } else {
            None
        };
        if let Some(card) = lone_pick {
            publish_finalized_owner_library_subjects(state, ability, &[card]);
            Some(card)
        } else {
            // CR 402.3: carry the producer's scan scope on the prompt only when it
            // reaches a private zone. The scope is part of `waiting_for`, so it is
            // retired atomically when an accepted answer replaces the prompt and
            // cannot ride into a later prompt that never declared its own scope.
            let privacy_zones = scan_zones
                .iter()
                .any(|zone| !zone.is_public())
                .then_some(scan_zones.clone());
            // CR 608.2d + CR 800.4a: the bounds the pick would have had with the withheld cards offered.
            let entry_withheld = (!withheld.is_empty()).then(|| {
                let (count, min_count, _) = resolution_choice_cardinality(
                    state,
                    ability,
                    eligible.len() + withheld.len(),
                    up_to,
                );
                crate::types::game_state::EntryWithheldPick {
                    cards: withheld,
                    count,
                    min_count,
                }
            });
            state.set_waiting_for(WaitingFor::EffectZoneChoice {
                prior_choices: Default::default(),
                player: filter_controller,
                cards: eligible,
                count: choice_count,
                min_count,
                up_to: choice_up_to,
                source_id: ability.source_id,
                effect_kind: EffectKind::ChangeZone,
                // A mixed scope with a private leg must report the private zone so
                // visibility redaction can key on the choice's scope, not on which
                // candidates happen to be eligible right now (CR 402.3).
                zone: scan_zones
                    .iter()
                    .copied()
                    .find(|zone| !zone.is_public())
                    .unwrap_or(scan_zone),
                destination: Some(dest_zone),
                enter_tapped: effect_enter_tapped,
                enter_transformed: effect_enter_transformed,
                enters_under_player,
                enters_attacking: effect_enters_attacking,
                owner_library,
                track_exiled_by_source,
                face_down_in_exile: ability.context.face_down_in_exile,
                // CR 708.2a + CR 708.3: carry the face-down profile across the
                // interactive `EffectZoneChoice` round-trip so a "return it face
                // down" selection resumes face down (not face up) when the player
                // resolves the choice.
                face_down_profile: face_down_profile.clone(),
                // CR 611.2e + CR 614.12: carry the with-entry effect derived at resolver
                // entry across the round-trip; the resume never re-derives it.
                with_entry_effect: with_entry_effect.clone(),
                enter_with_counters: effect_enter_with_counters.clone(),
                conditional_enter_with_counters: effect_conditional_enter_with_counters.clone(),
                count_param: 0,
                library_position: library_placement.clone(),
                library_shuffle,
                mass_library_order: None,
                is_cost_payment: false,
                // CR 614.12: carry the moved-object type gate across the
                // `EffectZoneChoice` round-trip so it is evaluated against the
                // chosen object on resume (Summoner's Grimoire).
                enters_modified_if: effect_enters_modified_if.clone(),
                // CR 611.2a + CR 610.3: carry the bounded-move duration across the
                // interactive round-trip so the multi-candidate path builds the
                // same `UntilSourceLeaves` exile link a lone pick does (Cloak and
                // Dagger, Entwined — issue #4235 review).
                duration: ability.duration.clone(),
                // CR 608.2c: the selection credits the instruction's performer, as
                // a lone pick does.
                performed_by: Some(performer),
                privacy_zones,
                entry_withheld,
            });
            // EffectResolved is emitted by the EffectZoneChoice handler after the player chooses
            // (matching the DiscardChoice pattern — single authority for the event).
            return Ok(None);
        }
    } else {
        None
    };

    // CR 303.4f + CR 303.4i + CR 301.5e: the host these cards enter attached to,
    // resolved once for the whole group. A pause stores its bound value. An
    // untargeted pick keeps its own rule (`untargeted_pick_attach_host`).
    let (targeted_objects, entry_host_request) = match picked {
        Some(card) => (
            vec![card],
            crate::types::proposed_event::TokenHostRequest::from_binding(false, pick_attach_host),
        ),
        None => (
            targeted_objects,
            forward_result_entry_host_request(state, ability),
        ),
    };
    let ctx = binding.iteration(
        ability,
        entry_spec.entry,
        MoveIterationOptions {
            face_down_profile: face_down_profile.clone(),
            with_entry_effect,
            library_placement,
            library_shuffle,
            enter_attached_to: entry_host_request.bound(),
        },
    );
    let _ = owner_library; // routing handled by move_to_zone (CR 400.7)

    // CR 603.2c + CR 608.2c: Detention Sphere pattern — "exile target [X] and all
    // other permanents with the same name as that permanent". The targeted exile
    // and the same-name mass exile form a single logical event.
    // If this ChangeZone to Exile has a sub_ability that is a ChangeZoneAll to
    // Exile with SameNameAsParentTarget, announce and deliver the target together
    // with its same-name matches as one population through this logical zone-change
    // group path.
    let mut move_objects = targeted_objects.clone();
    if let Some(sub) = same_name_mass_exile_sub(ability) {
        if let Effect::ChangeZoneAll {
            origin: sub_origin,
            target: sub_target,
            ..
        } = &sub.effect
        {
            let origin_zones = change_zone_all_origin_zones(state, *sub_origin, sub_target);
            let filter_ctx = crate::game::filter::FilterContext::from_ability(ability);
            // CR 607.2a: a pile filter's direct `ExiledBySource` membership reads the link store once for this scan.
            let pile = crate::game::filter::scan_linked_pile(state, sub_target, &filter_ctx);
            let filter_ctx = filter_ctx.scoped_to(&pile);
            let mut matches: Vec<ObjectId> = state
                .objects
                .iter()
                .filter(|(&id, obj)| {
                    origin_zones.contains(&obj.zone)
                        && obj.is_card_population_member()
                        && !targeted_objects.contains(&id)
                        && crate::game::filter::matches_target_filter_for_zone(
                            state,
                            id,
                            obj.zone,
                            sub_target,
                            &filter_ctx,
                        )
                })
                .map(|(&id, _)| id)
                .collect();
            matches.sort();
            move_objects.extend(matches);
            // CR 608.2c: the absorbed conjunct never runs as a chain step, but its
            // own printed continuation ("Then that player reveals their hand and
            // exiles all cards with that name …" — Legion's End; "That player
            // investigates …" — Declaration in Stone) is a later instruction of this
            // same resolution. Schedule it through the shared continuation authority:
            // the head's targets and chain context bind the conjunct's own anaphora
            // ("that player", "that name"). `drain_pending_continuation` resumes a
            // pending change-zone iteration (CR 608.2c) BEFORE any parked
            // continuation, so parking here keeps the written order on both the
            // synchronous path and a mid-move paused group completion.
            if let Some(trailing) = sub.sub_ability.as_deref() {
                let mut tail = trailing.clone();
                if crate::game::effects::should_propagate_parent_targets(ability, &tail) {
                    tail.mirror_targets_from(ability);
                }
                crate::game::effects::apply_parent_chain_context(&mut tail, ability, None, state);
                state.park_ability_continuation(PendingContinuation::new(Box::new(tail), state));
            }
        }
    }

    // CR 608.2c + CR 608.2f: declared partition pair — "put one of those
    // cards onto the battlefield instead of putting it into your hand". The
    // mover delivers its pick together with the complement sub's own
    // population as one simultaneous multi-destination batch with one trigger
    // event, exactly as the Detention Sphere arm above absorbs its conjunct.
    // The absorbed sub never runs as a chain step (the
    // `TailOwnership::Transferred` site reads the same predicate), even with
    // an empty complement — otherwise it would resolve as an empty move and
    // clobber `last_effect_count` with `Some(0)`.
    if let Some(sub) = partition_complement_sub(ability) {
        if let Effect::ChangeZone {
            origin: sub_origin,
            destination: sub_destination,
            target: sub_target,
            enter_transformed: sub_enter_transformed,
            enters_under: sub_enters_under,
            enter_tapped: sub_enter_tapped,
            enters_attacking: sub_enters_attacking,
            enter_with_counters: sub_enter_with_counters,
            conditional_enter_with_counters: sub_conditional_enter_with_counters,
            face_down_profile: sub_face_down_profile,
            enters_modified_if: sub_enters_modified_if,
            library_shuffle: sub_library_shuffle,
            ..
        } = &sub.effect
        {
            // CR 608.2c: the pick through the mover's own binding, the rest
            // through the sub's own `ParentTarget` binding — the forwarded
            // complement the chain driver hands it when it resolves standalone
            // — never re-derived by set subtraction.
            let mut pick = targeted_objects.clone();
            let mut complement = bound_move_members(state, sub, sub_target);
            // CR 303.4i: mirror the Aura hold-back below on the joint
            // population: with an unbound named host each Aura remains in its
            // current zone.
            if matches!(
                entry_host_request,
                crate::types::proposed_event::TokenHostRequest::Unbound
            ) {
                let aura_stays = |id: &ObjectId| {
                    state.objects.get(id).is_some_and(|object| {
                        object
                            .card_types
                            .subtypes
                            .iter()
                            .any(|subtype| subtype == "Aura")
                    })
                };
                pick.retain(|id| !aura_stays(id));
                complement.retain(|id| !aura_stays(id));
                if pick.is_empty() && complement.is_empty() {
                    state.last_effect_count = Some(0);
                    events.push(GameEvent::EffectResolved {
                        kind: EffectKind::from(&ability.effect),
                        source_id: ability.source_id,
                        subject: None,
                    });
                    return Ok(completed_result(0));
                }
            }
            // CR 614.12a + CR 614.13a: the same pre-entry snapshot as the
            // uniform path, over the joint population.
            crate::game::engine_replacement::capture_pre_entry_snapshot_for_entry(
                state,
                pick.iter().chain(complement.iter()).copied(),
                dest_zone,
            );
            // CR 603.6a + CR 614.12: per-member entry specs — the mover's for
            // the pick, the sub's own for the complement — resolved before any
            // member of the event moves.
            let sub_enters_under_player =
                resolve_enters_under_player(state, sub, "ChangeZone", sub_enters_under.as_ref())?;
            let sub_entry = EntryGateContext {
                destination: *sub_destination,
                controller_override: sub_enters_under_player,
                enter_transformed: *sub_enter_transformed,
            };
            let sub_resolved_counters: Vec<(CounterType, u32)> = sub_enter_with_counters
                .iter()
                .map(|(counter_type, qty)| {
                    let n = crate::game::quantity::resolve_quantity_with_targets(state, qty, sub)
                        .max(0) as u32;
                    (counter_type.clone(), n)
                })
                .collect();
            let sub_spec = ChangeZoneEntrySpec {
                entry: sub_entry,
                source_id: sub.source_id,
                enter_with_counters: &sub_resolved_counters,
                conditional_enter_with_counters: sub_conditional_enter_with_counters,
                enter_tapped: *sub_enter_tapped,
                enters_attacking: *sub_enters_attacking,
                enters_modified_if: sub_enters_modified_if.as_ref(),
            };
            let pick_entries =
                resolve_change_zone_member_entries(state, Some(ability), &entry_spec, &pick);
            let complement_entries =
                resolve_change_zone_member_entries(state, Some(sub), &sub_spec, &complement);
            let staged_pick: Vec<ChangeZoneMemberEntry> = pick_entries
                .iter()
                .filter(|member| {
                    staged_partition_member_survives(state, ability, member, dest_zone)
                })
                .cloned()
                .collect();
            let staged_complement: Vec<ChangeZoneMemberEntry> = complement_entries
                .iter()
                .filter(|member| {
                    staged_partition_member_survives(state, sub, member, *sub_destination)
                })
                .cloned()
                .collect();
            // CR 603.2c + CR 608.2c: one announcement per object at its own
            // destination, one logical group for the joint population.
            let mut announced = ZoneChangeAnnouncement::all(&pick, dest_zone);
            announced.extend(ZoneChangeAnnouncement::all(&complement, *sub_destination));
            let mut logical_zone_change_group =
                crate::game::triggers::allocate_logical_zone_change_group(state, &announced);
            for dropped in pick_entries
                .iter()
                .chain(complement_entries.iter())
                .filter(|member| {
                    !staged_pick
                        .iter()
                        .chain(staged_complement.iter())
                        .any(|m| m.object_id == member.object_id)
                })
            {
                logical_zone_change_group
                    .record_delivery_completion(
                        dropped.object_id,
                        crate::types::game_state::ZoneMoveCompletion::Remained,
                    )
                    .expect("partition member outside the staged batch remains in its zone");
            }
            // CR 608.2c: one heterogeneous staged batch — per-request
            // destinations through each population's own iteration context —
            // entered unconditionally, even 1+0.
            let sub_binding = BoundMoveInputs::resolve(state, sub, *sub_origin, sub_target);
            let sub_ctx = sub_binding.iteration(
                sub,
                sub_entry,
                MoveIterationOptions {
                    face_down_profile: sub_face_down_profile.clone(),
                    with_entry_effect: crate::game::effects::with_entry_effect(state, sub),
                    library_placement: member_library_placement(
                        *sub_destination,
                        None,
                        *sub_library_shuffle,
                    ),
                    library_shuffle: *sub_library_shuffle,
                    enter_attached_to: entry_host_request.bound(),
                },
            );
            let mut requests = change_zone_member_requests(&ctx, &staged_pick);
            requests.extend(change_zone_member_requests(&sub_ctx, &staged_complement));
            let selected: Vec<ObjectId> = staged_pick
                .iter()
                .map(|member| member.object_id)
                .chain(staged_complement.iter().map(|member| member.object_id))
                .collect();
            // CR 608.2c: the tail carries the mover's destination — the
            // battlefield arrival filter and the "put onto the battlefield
            // this way" cause stamp read it — with the mixed-destination
            // count policy over the joint selection.
            let tail = crate::types::game_state::ChangeZoneBatchTail {
                group_id: logical_zone_change_group.logical_group_id,
                effect_kind: EffectKind::from(&ability.effect),
                source_id: ctx.source_id,
                controller: ctx.controller,
                destination: dest_zone,
                count: crate::types::game_state::ChangeZoneCountPolicy::TargetedMixedArrivals {
                    selected: selected.clone(),
                },
                pending_return_result_producer: None,
                own_exile_links: crate::types::game_state::OwnExileLinkSettlement::Retain,
                arrangement: ChangeZoneArrangementPlan::OrdinaryDelivery,
                entry_collector: crate::game::effects::entry_occurrence_collector(
                    state,
                    Some(ability),
                ),
            };
            let group_id = tail.group_id;
            match crate::game::zone_pipeline::deliver_staged_change_zone_batch(
                state,
                requests,
                logical_zone_change_group,
                tail,
                ctx.origin,
                events,
            ) {
                crate::game::zone_pipeline::StagedChangeZoneOutcome::Paused => {
                    *parked_group = Some(group_id);
                    return Ok(None);
                }
                crate::game::zone_pipeline::StagedChangeZoneOutcome::Settled { group, members } => {
                    let settled = crate::types::game_state::change_zone_settled_facts(
                        &group,
                        &members,
                        &crate::types::game_state::ChangeZoneCountPolicy::TargetedMixedArrivals {
                            selected,
                        },
                        dest_zone,
                    );
                    if let Some(arrivals) = arrivals {
                        *arrivals = settled
                            .records
                            .iter()
                            .filter_map(crate::types::game_state::battlefield_arrival_from_record)
                            .collect();
                    }
                    state.last_effect_count = Some(settled.policy_count);
                    if state.active_change_zone_frame().is_some_and(|frame| {
                        frame.pending.is_none() && frame.awaiting_batch.is_none()
                    }) {
                        let _ = state
                            .take_active_change_zone_frame()
                            .expect("completed ChangeZone owns the active frame");
                    }
                    events.push(GameEvent::EffectResolved {
                        kind: EffectKind::from(&ability.effect),
                        source_id: ability.source_id,
                        subject: None,
                    });
                    return Ok(completed_result(settled.arrival_count));
                }
            }
        }
    }

    // CR 303.4i: the effect names a host and nothing binds it, so the host is
    // undefined and each Aura remains in its current zone: it is not part of
    // the entry at all (no CR 303.4f host choice, no zone change). CR 301.5e:
    // an Equipment still enters, unattached (`enter_attached_to` is `None`).
    if matches!(
        entry_host_request,
        crate::types::proposed_event::TokenHostRequest::Unbound
    ) {
        move_objects.retain(|id| {
            !state.objects.get(id).is_some_and(|object| {
                object
                    .card_types
                    .subtypes
                    .iter()
                    .any(|subtype| subtype == "Aura")
            })
        });
        if move_objects.is_empty() {
            state.last_effect_count = Some(0);
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(completed_result(0));
        }
    }

    // CR 614.12a + CR 614.13a: same pre-loop snapshot as the mass path, for a
    // targeted multi-`ChangeZone` co-entry that brings in one or more devourers.
    // Captured before any member enters so every co-arriver (and the devourers
    // themselves) is excluded regardless of iteration order.
    crate::game::engine_replacement::capture_pre_entry_snapshot_for_entry(
        state,
        move_objects.iter().copied(),
        dest_zone,
    );

    // CR 603.6a + CR 614.12: one event — every member's gates read the board
    // before any member moves.
    let members =
        resolve_change_zone_member_entries(state, Some(ability), &entry_spec, &move_objects);

    // CR 608.2c: "that many" in a later instruction refers back to the number
    // of objects this targeted move actually relocated (e.g. Vengeful Regrowth:
    // "Return up to three target land cards ... Create that many ... tokens").
    // Tracked the same way the mass `resolve_all` path counts, so the chained
    // sub-ability's `QuantityRef::EventContextAmount` resolves correctly.
    let mut moved_count: i32 = 0;
    let mut logical_zone_change_group = crate::game::triggers::allocate_logical_zone_change_group(
        state,
        // CR 603.2c + CR 608.2c: the announcement covers the JOINT population —
        // the chosen target and the absorbed same-name conjunct — so all of
        // their moves announce together before any member moves.
        &ZoneChangeAnnouncement::all(&move_objects, dest_zone),
    );
    let mut entrants =
        crate::game::zone_pipeline::SimultaneousEntrants::of(&logical_zone_change_group);
    let logical_group_event_start = events.len();
    // CR 608.2c: two or more determined members are one announced
    // simultaneous ChangeZone population. The producer transfers its exact
    // requests and allocated group to the staged owner; a pause retains the
    // unresolved member context instead of dropping the suffix.
    let staged_members: Vec<ChangeZoneMemberEntry> = members
        .iter()
        .filter(|member| {
            // CR 704.5d: a token that has ceased to exist has no object to stage.
            if !state.objects.contains_key(&member.object_id) {
                return false;
            }
            if dest_zone != Zone::Exile {
                return true;
            }
            let acting_player = state
                .objects
                .get(&member.object_id)
                .map(|obj| obj.controller)
                .unwrap_or(ability.controller);
            !crate::game::static_abilities::triggered_cause_sacrifice_or_exile_muzzled(
                state,
                ability,
                member.object_id,
                acting_player,
            )
        })
        .cloned()
        .collect();
    if staged_members.len() >= 2
        && !population_reorders_the_library(
            state,
            staged_members.iter().map(|member| member.object_id),
            dest_zone,
        )
    {
        for muzzled in members.iter().filter(|member| {
            !staged_members
                .iter()
                .any(|m| m.object_id == member.object_id)
        }) {
            logical_zone_change_group
                .record_delivery_completion(
                    muzzled.object_id,
                    crate::types::game_state::ZoneMoveCompletion::Remained,
                )
                .expect("muzzled ChangeZone member remains in its original zone");
        }
        let mut requests = change_zone_member_requests(&ctx, &staged_members);
        // CR 608.2c: each revealer performs their own member of the move.
        if super::reveal_top::is_revealed_card_move(&ability.effect) {
            if let Some(reveal) = ability.context.revealed_cards_by_player.as_deref() {
                for request in &mut requests {
                    if let Some((player, _)) = reveal.cards.iter().find(|(_, card)| {
                        card.as_ref()
                            .is_some_and(|card| card.object_id == request.object_id)
                    }) {
                        request.mods.performed_by = Some(*player);
                    }
                }
            }
        }
        let selected: Vec<ObjectId> = staged_members
            .iter()
            .map(|member| member.object_id)
            .collect();
        let tail = crate::types::game_state::ChangeZoneBatchTail {
            group_id: logical_zone_change_group.logical_group_id,
            effect_kind: EffectKind::from(&ability.effect),
            source_id: ctx.source_id,
            controller: ctx.controller,
            destination: dest_zone,
            count: crate::types::game_state::ChangeZoneCountPolicy::TargetedArrivals {
                selected: selected.clone(),
            },
            pending_return_result_producer: None,
            own_exile_links: crate::types::game_state::OwnExileLinkSettlement::Retain,
            arrangement: ChangeZoneArrangementPlan::OrdinaryDelivery,
            // CR 603.10 + CR 611.2e: a later "is/has" instruction of this resolution that applies
            // with the entry takes the population's entry occurrences to the post-action collector.
            entry_collector: crate::game::effects::entry_occurrence_collector(state, Some(ability)),
        };
        let group_id = tail.group_id;
        match crate::game::zone_pipeline::deliver_staged_change_zone_batch(
            state,
            requests,
            logical_zone_change_group,
            tail,
            ctx.origin,
            events,
        ) {
            crate::game::zone_pipeline::StagedChangeZoneOutcome::Paused => {
                *parked_group = Some(group_id);
                return Ok(None);
            }
            crate::game::zone_pipeline::StagedChangeZoneOutcome::Settled { group, members } => {
                let settled = crate::types::game_state::change_zone_settled_facts(
                    &group,
                    &members,
                    &crate::types::game_state::ChangeZoneCountPolicy::TargetedArrivals { selected },
                    dest_zone,
                );
                if let Some(arrivals) = arrivals {
                    *arrivals = settled
                        .records
                        .iter()
                        .filter_map(crate::types::game_state::battlefield_arrival_from_record)
                        .collect();
                }
                state.last_effect_count = Some(settled.policy_count);
                if state
                    .active_change_zone_frame()
                    .is_some_and(|frame| frame.pending.is_none() && frame.awaiting_batch.is_none())
                {
                    let _ = state
                        .take_active_change_zone_frame()
                        .expect("completed ChangeZone owns the active frame");
                }
                events.push(GameEvent::EffectResolved {
                    kind: EffectKind::from(&ability.effect),
                    source_id: ability.source_id,
                    subject: None,
                });
                return Ok(completed_result(settled.arrival_count));
            }
        }
    }
    crate::game::layers::flush_remote_ability_recipients_before_zone_exit(
        state,
        members.iter().map(|member| member.object_id),
    );
    for (i, member) in members.iter().enumerate() {
        let obj_id = &member.object_id;
        if dest_zone == Zone::Exile {
            let acting_player = state
                .objects
                .get(obj_id)
                .map(|obj| obj.controller)
                .unwrap_or(ability.controller);
            if crate::game::static_abilities::triggered_cause_sacrifice_or_exile_muzzled(
                state,
                ability,
                *obj_id,
                acting_player,
            ) {
                logical_zone_change_group
                    .record_delivery_completion(
                        *obj_id,
                        crate::types::game_state::ZoneMoveCompletion::Remained,
                    )
                    .expect("muzzled ChangeZone member remains in its original zone");
                continue;
            }
        }

        // CR 608.2c: snapshot the pre-move zone so the post-move check below
        // counts only objects this move actually relocated to the destination
        // (a no-op or replacement-prevented move returns `Done` without moving).
        // Mirrors the mass path's `departed`/`moved_count` accounting and the
        // drain's resume-side increment.
        let before_zone = state.objects.get(obj_id).map(|object| object.zone);
        let moved_to_dest = |state: &GameState| {
            before_zone != Some(dest_zone)
                && state
                    .objects
                    .get(obj_id)
                    .is_some_and(|object| object.zone == dest_zone)
        };
        let anticipated_pause = anticipated_zone_change_delivery(
            state,
            *obj_id,
            ctx.destination,
            ctx.source_id,
            ctx.face_down_in_exile,
        );
        let delivery_start = events.len();
        let stack_depth_before_zone_move = state.resolution_stack.capture_child_boundary();
        let owner = change_zone_member_owner(
            logical_zone_change_group.logical_group_id,
            anticipated_pause.as_ref(),
        );
        match process_one_zone_move_with_terminal(
            state,
            &mut entrants,
            &ctx,
            member,
            owner,
            ExitLayersFlush::GroupAlreadyFlushed,
            logical_zone_change_group.announced_members(),
            events,
        ) {
            crate::game::zone_pipeline::ZoneMoveTerminalResult::Completed(completion) => {
                logical_zone_change_group
                    .record_delivery_completion(*obj_id, completion)
                    .expect("logical ChangeZone member records its exact terminal outcome");
                if moved_to_dest(state) {
                    moved_count += 1;
                }
            }
            crate::game::zone_pipeline::ZoneMoveTerminalResult::NeedsAuraAttachmentChoice => {
                // CR 303.4f + CR 603.6a: the host is chosen as the Aura enters, so
                // the drain counts this entry and checks its triggers after the
                // answer ("When this Aura enters, if enchanted permanent is
                // tapped"). Only the earlier deliveries are checked here.
                crate::game::triggers::append_and_collect_logical_zone_trigger_segment(
                    state,
                    &mut logical_zone_change_group,
                    &events[logical_group_event_start..delivery_start],
                )
                .expect("paused ChangeZone retains its explicit delivery prefix");
                state.push_change_zone_iteration(
                    crate::types::game_state::PendingChangeZoneIteration {
                        library_reorder: None,
                        pending_return_result_producer: None,
                        logical_zone_change_group,
                        paused_current: anticipated_pause.map(|mut boundary| {
                            boundary.append_delivery_events(&events[delivery_start..]);
                            boundary
                        }),
                        remaining: members[i + 1..].to_vec(),
                        source_id: ctx.source_id,
                        controller: ctx.controller,
                        performed_by: ctx.performed_by,
                        origin: ctx.origin,
                        destination: ctx.destination,
                        enter_transformed: ctx.enter_transformed,
                        enters_under_player: ctx.enters_under_player,
                        duration: ctx.duration.clone(),
                        track_exiled_by_source: ctx.track_exiled_by_source,
                        face_down_in_exile: ctx.face_down_in_exile,
                        // CR 608.2c: carry the running count so the drain stamps
                        // `last_effect_count` with the full targeted-move total
                        // when the resumed iteration completes. A picked card
                        // carries none, as a chosen one does: an amount paid
                        // before the move stays "that much" after it.
                        moved_count: picked.is_none().then_some(moved_count),
                        // CR 708.2a + CR 708.3: preserve the face-down profile so
                        // the resumed members of a paused face-down return still
                        // enter face down.
                        face_down_profile: ctx.face_down_profile.clone(),
                        with_entry_effect: ctx.with_entry_effect.clone(),
                        host_restriction: ctx.host_restriction.clone(),
                        library_placement: ctx.library_placement,
                        library_shuffle: ctx.library_shuffle,
                        enter_attached_to: ctx.enter_attached_to,
                        effect_kind: EffectKind::from(&ability.effect),
                    },
                );
                return Ok(None);
            }
            crate::game::zone_pipeline::ZoneMoveTerminalResult::NeedsChoice(player) => {
                // CR 614.12b + CR 614.1c + CR 614.13: stash the unprocessed targets
                // so `drain_pending_change_zone_iteration` resumes the loop after
                // the player resolves this replacement. Without the stash, every
                // target after the first NeedsChoice would be silently dropped
                // (issue #535).
                let paused_current = crate::game::zone_pipeline::parked_member_boundary(
                    state,
                    logical_zone_change_group.logical_group_id,
                    anticipated_pause,
                    &events[delivery_start..],
                )
                .expect("zone-change pause must retain its exact boundary");
                // CR 603.2c + CR 608.2c: when entry has already emitted its
                // move before a child choice, the paused member retains that
                // slice for the drain to collect. Retain only the earlier
                // events here so that entry contributes exactly one occurrence.
                let prefix_end = if paused_current.delivery_events.is_empty() {
                    events.len()
                } else {
                    delivery_start
                };
                crate::game::triggers::append_and_collect_logical_zone_trigger_segment(
                    state,
                    &mut logical_zone_change_group,
                    &events[logical_group_event_start..prefix_end],
                )
                .expect("paused ChangeZone retains its explicit delivery prefix");
                // CR 400.7j: the rider binds to this move's group even when a
                // child replacement frame is above the parked ChangeZone owner.
                *parked_group = Some(logical_zone_change_group.logical_group_id);
                state.push_change_zone_iteration_after_child(
                    crate::types::game_state::PendingChangeZoneIteration {
                        library_reorder: None,
                        pending_return_result_producer: None,
                        logical_zone_change_group,
                        paused_current: Some(paused_current),
                        remaining: members[i + 1..].to_vec(),
                        source_id: ctx.source_id,
                        controller: ctx.controller,
                        performed_by: ctx.performed_by,
                        origin: ctx.origin,
                        destination: ctx.destination,
                        enter_transformed: ctx.enter_transformed,
                        enters_under_player: ctx.enters_under_player,
                        duration: ctx.duration.clone(),
                        track_exiled_by_source: ctx.track_exiled_by_source,
                        face_down_in_exile: ctx.face_down_in_exile,
                        // CR 608.2c: carry the running count so the drain stamps
                        // `last_effect_count` with the full targeted-move total
                        // when the resumed iteration completes. A picked card
                        // carries none, as a chosen one does: an amount paid
                        // before the move stays "that much" after it.
                        moved_count: picked.is_none().then_some(moved_count),
                        // CR 708.2a + CR 708.3: preserve the face-down profile so
                        // the resumed members of a paused face-down return still
                        // enter face down.
                        face_down_profile: ctx.face_down_profile.clone(),
                        with_entry_effect: ctx.with_entry_effect.clone(),
                        host_restriction: ctx.host_restriction.clone(),
                        library_placement: ctx.library_placement,
                        library_shuffle: ctx.library_shuffle,
                        enter_attached_to: ctx.enter_attached_to,
                        effect_kind: EffectKind::from(&ability.effect),
                    },
                    stack_depth_before_zone_move,
                );
                // CR 614.12a: park (don't clobber) — a Devour as-enters sacrifice
                // may already have surfaced its own `EffectZoneChoice`.
                crate::game::replacement::park_waiting_for(state, player);
                // EffectResolved is emitted by the drain after the loop completes —
                // do NOT emit here.
                return Ok(None);
            }
        }
    }

    // CR 614.13a: targeted multi-ChangeZone co-entry completed without pausing —
    // clear the pre-entry Devour snapshot (its lifetime = this entry event).
    if state
        .active_change_zone_frame()
        .is_some_and(|frame| frame.pending.is_none() && frame.awaiting_batch.is_none())
    {
        let _ = state
            .take_active_change_zone_frame()
            .expect("completed ChangeZone owns the active frame");
    }

    // CR 608.2c: record how many objects this move relocated so a downstream
    // sub-ability's `QuantityRef::EventContextAmount` ("that many") resolves to
    // the actual count — mirrors the mass `resolve_all` tail. (The paused path
    // defers this stamp to the drain, which owns the trailing `EffectResolved`.)
    state.last_effect_count = Some(moved_count);

    // CR 603.10 + CR 611.2e + CR 608.2c: when a later "is/has" instruction of this resolution may
    // still apply with this entry and no later instruction acts on a moved object after the entry,
    // its triggers are checked once that effect exists; otherwise the owner checks them now.
    // CR 603.2c: the hand-off covers the whole group, so a member that ends outside the
    // battlefield keeps every occurrence with the owner.
    let collector = crate::game::effects::entry_occurrence_collector(state, Some(ability))
        .for_group(
            &logical_zone_change_group,
            &events[logical_group_event_start..],
        );
    crate::game::triggers::complete_logical_zone_trigger_collection_for(
        state,
        &mut logical_zone_change_group,
        &mut events[logical_group_event_start..],
        collector,
    )
    .expect("completed ChangeZone owns every terminal member outcome");

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    if let Some(arrivals) = arrivals {
        *arrivals =
            crate::types::game_state::selected_battlefield_arrivals(&logical_zone_change_group);
    }

    Ok(completed_result(count_selected_zone_arrivals(
        &events[events_before..],
        &targeted_objects,
        dest_zone,
    )))
}

/// CR 614.6 + CR 608.2c: Count only selected members that actually arrived in
/// the requested destination during this operation's exact event slice.
pub(crate) fn count_selected_zone_arrivals(
    events: &[GameEvent],
    selected: &[ObjectId],
    destination: Zone,
) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged { object_id, to, .. }
                    if *to == destination && selected.contains(object_id)
            )
        })
        .count()
}

/// CR 614.12 + CR 110.2a + CR 712.11a: how a moved object will enter — the
/// inputs an effect-carried entry gate needs to read it as it would exist on
/// the battlefield.
#[derive(Clone, Copy, Debug)]
pub(crate) struct EntryGateContext {
    pub destination: Zone,
    /// The resolved `enters_under` override; `None` = the zone move's default.
    pub controller_override: Option<PlayerId>,
    pub enter_transformed: bool,
}

impl EntryGateContext {
    /// The entry descriptor of a `ChangeZone` ability; `None` for any other
    /// effect, which keeps the pre-move read.
    fn from_change_zone(state: &GameState, ability: &ResolvedAbility) -> Option<Self> {
        let (effect_name, destination, enters_under, enter_transformed) = match &ability.effect {
            Effect::ChangeZone {
                destination,
                enters_under,
                enter_transformed,
                ..
            } => ("ChangeZone", *destination, enters_under, *enter_transformed),
            Effect::ChangeZoneAll {
                destination,
                enters_under,
                ..
            } => ("ChangeZoneAll", *destination, enters_under, false),
            _ => return None,
        };
        let controller_override =
            match resolve_enters_under_player(state, ability, effect_name, enters_under.as_ref()) {
                Ok(controller_override) => controller_override,
                // CR 110.2a: the resolver already surfaced this error at resolver entry; keep the pre-move read.
                Err(_) => return None,
            };
        Some(Self {
            destination,
            controller_override,
            enter_transformed,
        })
    }
}

/// CR 614.12: the effect-carried entry modifications of one `ChangeZone`
/// event, before they are resolved per member: the entry descriptor, the
/// unconditional and conditional entry counters, and the tapped/attacking
/// riders with their moved-object gate.
pub(crate) struct ChangeZoneEntrySpec<'a> {
    pub entry: EntryGateContext,
    pub source_id: ObjectId,
    pub enter_with_counters: &'a [(CounterType, u32)],
    pub conditional_enter_with_counters: &'a [(TargetFilter, CounterType, QuantityExpr)],
    pub enter_tapped: EtbTapState,
    pub enters_attacking: bool,
    pub enters_modified_if: Option<&'a TargetFilter>,
}

/// CR 603.6a + CR 614.12: resolve the entry modifications one member of a
/// `ChangeZone` event enters with. Call before any member of the event moves;
/// `state` is the pre-event board every member's projection reads.
///
/// `binding` binds the conditional counter filters and quantities. `None` is
/// the `EffectZoneChoice` case with no resolvable root ability, which keeps
/// the unconditional counters only.
pub(crate) fn resolve_change_zone_member_entry(
    state: &GameState,
    binding: Option<&ResolvedAbility>,
    spec: &ChangeZoneEntrySpec<'_>,
    object_id: ObjectId,
) -> ChangeZoneMemberEntry {
    let enter_with_counters = binding.map_or_else(
        || spec.enter_with_counters.to_vec(),
        |ability| {
            enter_with_counters_for_entry(
                state,
                ability,
                object_id,
                Some(spec.entry),
                spec.enter_with_counters,
                spec.conditional_enter_with_counters,
            )
        },
    );
    let (enter_tapped, enters_attacking) = effective_enter_mods(
        state,
        object_id,
        spec.entry,
        spec.source_id,
        spec.enter_tapped,
        spec.enters_attacking,
        spec.enters_modified_if,
    );
    ChangeZoneMemberEntry {
        object_id,
        enter_with_counters,
        enter_tapped,
        enters_attacking,
    }
}

/// CR 603.6a + CR 614.12: resolve every member of one `ChangeZone` event.
/// Call before any member of the event moves; `state` is the pre-event board
/// every member's projection reads, so a co-entrant's presence and statics never
/// affect another member's gates. `binding` is as for
/// [`resolve_change_zone_member_entry`].
pub(crate) fn resolve_change_zone_member_entries(
    state: &GameState,
    binding: Option<&ResolvedAbility>,
    spec: &ChangeZoneEntrySpec<'_>,
    members: &[ObjectId],
) -> Vec<ChangeZoneMemberEntry> {
    members
        .iter()
        .map(|&object_id| resolve_change_zone_member_entry(state, binding, spec, object_id))
        .collect()
}

/// CR 614.12: the reading an effect-carried entry gate checks. Battlefield entry
/// reads the projected entrant; any other destination keeps the pre-move read.
///
/// Each gate consumer (`enter_with_counters_for_object`, `effective_enter_mods`,
/// and through them `resolve_change_zone_member_entry`) builds its own
/// projection, and only when its gate is non-empty, so an entrant costs at most
/// two projections. Multiple independent gates may apply to the same entrant
/// (as Semester's End's ruling permits), so one shared projection is not
/// threaded through the two call paths.
fn entry_gate_projection(
    state: &GameState,
    obj_id: ObjectId,
    entry: EntryGateContext,
) -> Option<crate::game::filter::BattlefieldEntrantProjection> {
    if entry.destination != Zone::Battlefield {
        return None;
    }
    crate::game::filter::BattlefieldEntrantProjection::new(
        state,
        obj_id,
        entry.controller_override,
        entry.enter_transformed,
    )
}

/// CR 614.12: evaluate an entry gate's `filter` against the projected entrant
/// when there is one, otherwise against the object where it is.
fn entry_gate_matches(
    state: &GameState,
    obj_id: ObjectId,
    projection: Option<&crate::game::filter::BattlefieldEntrantProjection>,
    filter: &TargetFilter,
    ctx: &crate::game::filter::FilterContext<'_>,
) -> bool {
    projection.map_or_else(
        || crate::game::filter::matches_target_filter(state, obj_id, filter, ctx),
        |projection| projection.matches(filter, ctx),
    )
}

/// CR 122.1 + CR 614.1c: Merge unconditional and conditional entry-time counters
/// for one object about to enter via `ChangeZone`.
///
/// CR 614.12: on battlefield entry each conditional filter reads the entrant as it would exist on the battlefield (`BattlefieldEntrantProjection`); other destinations read the object where it is.
pub(crate) fn enter_with_counters_for_object(
    state: &GameState,
    ability: &ResolvedAbility,
    obj_id: ObjectId,
    base: &[(CounterType, u32)],
    conditional: &[(TargetFilter, CounterType, QuantityExpr)],
) -> Vec<(CounterType, u32)> {
    let entry = EntryGateContext::from_change_zone(state, ability);
    enter_with_counters_for_entry(state, ability, obj_id, entry, base, conditional)
}

/// CR 614.12: the entry-counter merge with the entry descriptor supplied by the
/// caller; `None` keeps the pre-move read. `ability` binds the gate filters and
/// the counter quantities.
fn enter_with_counters_for_entry(
    state: &GameState,
    ability: &ResolvedAbility,
    obj_id: ObjectId,
    entry: Option<EntryGateContext>,
    base: &[(CounterType, u32)],
    conditional: &[(TargetFilter, CounterType, QuantityExpr)],
) -> Vec<(CounterType, u32)> {
    let mut counters = base.to_vec();
    if conditional.is_empty() {
        return counters;
    }
    let ctx = crate::game::filter::FilterContext::from_ability(ability);
    let projection = entry.and_then(|entry| entry_gate_projection(state, obj_id, entry));
    for (filter, counter_type, count) in conditional {
        if entry_gate_matches(state, obj_id, projection.as_ref(), filter, &ctx) {
            let n = crate::game::quantity::resolve_quantity_with_targets(state, count, ability)
                .max(0) as u32;
            counters.push((counter_type.clone(), n));
        }
    }
    counters
}

/// Resolve the ability currently driving a `ChangeZone` pause/resume for
/// `source_id`, preferring the popped `resolving_stack_entry` over the live stack.
pub(crate) fn resolving_stack_ability_for_source(
    state: &GameState,
    source_id: ObjectId,
) -> Option<ResolvedAbility> {
    state
        .resolving_stack_entry
        .as_ref()
        .filter(|entry| entry.id == source_id || entry.source_id == source_id)
        .and_then(|entry| entry.ability())
        .or_else(|| {
            state
                .stack
                .iter()
                .find(|entry| entry.id == source_id || entry.source_id == source_id)
                .and_then(|entry| entry.ability())
        })
        .cloned()
}

/// Per-iteration context for the multi-target `ChangeZone` loop. Captured once
/// per `resolve` call (and once per `EffectZoneChoice` resolution) so that the
/// loop body and the post-pause drain share one parameter bundle. Mirrors
/// the captured fields on [`crate::types::game_state::PendingChangeZoneIteration`]
/// minus `remaining`, `effect_kind` and the logical-group fields. Per-member
/// entry modifications travel on each [`ChangeZoneMemberEntry`] instead.
#[derive(Clone)]
pub(crate) struct ChangeZoneIterationCtx {
    pub source_id: ObjectId,
    /// Family controller, controller-relative duration anchor, and the
    /// `EntryOwnership::ActorOwns` input (`MoveActors::ownership_actor`) on
    /// direct, mass and search paths. The interactive `EffectZoneChoice` resume
    /// supplies its chooser here.
    pub controller: PlayerId,
    /// Instruction performer (CR 608.2c), independent of the family and
    /// duration authority above: the effect's parsed `actor`, resolved once by
    /// `instruction_performer` and carried across an interactive
    /// `EffectZoneChoice` as its `performed_by`.
    pub performed_by: PlayerId,
    pub origin: Option<Zone>,
    pub destination: Zone,
    pub enter_transformed: bool,
    /// CR 110.2a: Resolved-once controller override. `Some(pid)` routes the
    /// moved object to `pid` on battlefield entry; `None` keeps the object
    /// under its owner's control. Pre-resolved from
    /// `Effect::ChangeZone.enters_under` at resolver entry.
    pub enters_under_player: Option<PlayerId>,
    pub duration: Option<Duration>,
    pub track_exiled_by_source: bool,
    /// Typed SearchLibrary intent carried through multi-object and pause/resume paths.
    pub face_down_in_exile: crate::types::ability::ExileConcealment,
    /// CR 708.2a + CR 708.3: `Some` turns the object face down before it enters
    /// the battlefield with these characteristics ("return it face down ... It's
    /// a Forest land" — Yedora). `None` = normal face-up entry.
    pub face_down_profile: Option<crate::types::ability::FaceDownProfile>,
    /// CR 611.2e + CR 614.12: the same-resolution "is/has" effect that applies
    /// simultaneously with the entry ([`WithEntryEffect`]). Derived once at the
    /// instruction's resolver entry; mirrors `face_down_profile`.
    ///
    /// [`WithEntryEffect`]: crate::types::proposed_event::WithEntryEffect
    pub with_entry_effect: Option<Box<crate::types::proposed_event::WithEntryEffect>>,
    /// CR 303.4f: the instruction's restriction on what an Aura it puts onto the
    /// battlefield may be attached to ([`EntryHostRestriction`]). Derived once at
    /// the instruction's resolver entry from `Effect::ChangeZoneAll.host_restriction`;
    /// `None` for every other instruction.
    ///
    /// [`EntryHostRestriction`]: crate::types::proposed_event::EntryHostRestriction
    pub host_restriction: Option<Box<crate::types::proposed_event::EntryHostRestriction>>,
    /// CR 401.4 + CR 701.24a: When `Some`, suppresses auto-shuffle and places
    /// each object at the specified library position.
    pub library_placement: Option<LibraryPosition>,
    /// CR 701.24a + CR 731.3: `TerminalShuffle` when `library_placement` is the
    /// transient position of a "shuffle [set] into [library]" move.
    pub library_shuffle: LibraryShuffleMode,
    /// CR 303.4f: Pre-resolved Aura host for search/tutor "enters attached" wiring.
    pub enter_attached_to: Option<AttachTarget>,
}

/// CR 614.12 + CR 614.12a: Resolve the effective enter-modifiers for one moved
/// object. The riders (`base_tapped`, `base_attacking`) apply only when `gate`
/// is `None` (unconditional) or the moved object, read as it would exist on the
/// battlefield (`BattlefieldEntrantProjection`), matches it; otherwise the object
/// enters normally `(Unspecified, false)`. The choice is still made before the
/// object enters (CR 614.12a). A non-battlefield destination reads the object
/// where it is.
pub(crate) fn effective_enter_mods(
    state: &GameState,
    obj_id: ObjectId,
    entry: EntryGateContext,
    source_id: ObjectId,
    base_tapped: EtbTapState,
    base_attacking: bool,
    gate: Option<&TargetFilter>,
) -> (EtbTapState, bool) {
    match gate {
        None => (base_tapped, base_attacking),
        Some(filter) => {
            let ctx = crate::game::filter::FilterContext::from_source(state, source_id);
            let projection = entry_gate_projection(state, obj_id, entry);
            if entry_gate_matches(state, obj_id, projection.as_ref(), filter, &ctx) {
                (base_tapped, base_attacking)
            } else {
                (EtbTapState::Unspecified, false)
            }
        }
    }
}

/// Move one object through the full zone-change pipeline used by the
/// multi-target `ChangeZone` resolution loop and the `EffectZoneChoice`
/// multi-card resume path. Returns `ZoneMoveResult` so the caller can stash
/// and pause on `NeedsChoice` (issue #535).
///
/// Encapsulates: emblem guard (CR 114.5), origin-mismatch skip (CR 400.7 /
/// CR 603.7c), controller override (CR 110.2a), the pipeline call, and the
/// `enter_attacking` post-step (CR 508.4).
pub(crate) fn process_one_zone_move(
    state: &mut GameState,
    ctx: &ChangeZoneIterationCtx,
    member: &ChangeZoneMemberEntry,
    events: &mut Vec<GameEvent>,
) -> ZoneMoveResult {
    // CR 508.4: its one caller, `search_outside_game.rs`, parks no logical owner,
    // so a paused attacking entry is seated by a seat frame parked at the
    // boundary captured here, before the move's operation pushes a frame.
    let attack_seat = crate::game::zone_pipeline::PausedEntryAttackSeat::seat_frame(state);
    process_one_zone_move_with_attack_seat(
        state,
        ctx,
        member,
        attack_seat,
        None,
        ExitLayersFlush::BeforeExit,
        &[],
        events,
    )
    .into_zone_move_result()
}

/// CR 731.3 + CR 603.10a: the announcing owner of one ChangeZone-family
/// member's move — the iteration's logical group and the member's pre-move
/// incarnation. A merged member's component batch links to it.
pub(crate) fn change_zone_member_owner(
    group: crate::types::identifiers::LogicalZoneChangeGroupId,
    anticipated_pause: Option<&crate::types::game_state::PendingZoneChangeDelivery>,
) -> Option<crate::game::zone_pipeline::MemberDeliveryOwner> {
    anticipated_pause.map(|boundary| crate::game::zone_pipeline::MemberDeliveryOwner {
        group,
        member: boundary.member,
        expected_event: None,
        population_devour_snapshot: None,
        approved_post_replacement: None,
        inherited_arrangements: Vec::new(),
    })
}

/// Its callers, the targeted loop, the drain's resume of `remaining` members and
/// the two `EffectZoneChoice` member loops, each park a
/// `PendingChangeZoneIteration` on `NeedsChoice`, whose resume takes an owed
/// attacking seat (CR 508.4). Each owner waits beneath its member's complete
/// child stack. CR 603.6a: each caller is the
/// logical owner of a change, and the member is delivered with that change's
/// prospective `entrants` published, which the caller collected once before its
/// loop (`zone_pipeline::SimultaneousEntrants`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn process_one_zone_move_with_terminal(
    state: &mut GameState,
    entrants: &mut crate::game::zone_pipeline::SimultaneousEntrants,
    ctx: &ChangeZoneIterationCtx,
    member: &ChangeZoneMemberEntry,
    owner: Option<crate::game::zone_pipeline::MemberDeliveryOwner>,
    // CR 400.7 + CR 613.1f: whether this member still owes the real exit-layer
    // flush or belongs to a group the caller already flushed once.
    exit_layers: ExitLayersFlush,
    event_members: &[ObjectIncarnationRef],
    events: &mut Vec<GameEvent>,
) -> crate::game::zone_pipeline::ZoneMoveTerminalResult {
    entrants.deliver_member(state, member.object_id, |state| {
        process_one_zone_move_with_attack_seat(
            state,
            ctx,
            member,
            crate::game::zone_pipeline::PausedEntryAttackSeat::ResumingOwner,
            owner,
            exit_layers,
            event_members,
            events,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn process_one_zone_move_with_attack_seat(
    state: &mut GameState,
    ctx: &ChangeZoneIterationCtx,
    member: &ChangeZoneMemberEntry,
    attack_seat: crate::game::zone_pipeline::PausedEntryAttackSeat,
    owner: Option<crate::game::zone_pipeline::MemberDeliveryOwner>,
    exit_layers: ExitLayersFlush,
    // CR 614.4 + CR 614.12: the announced members of the entry event this member belongs to
    // (`LogicalZoneChangeGroup::announced_members`).
    event_members: &[ObjectIncarnationRef],
    events: &mut Vec<GameEvent>,
) -> crate::game::zone_pipeline::ZoneMoveTerminalResult {
    let obj_id = member.object_id;
    // CR 400.7 + CR 111.7 + CR 114.5 + CR 603.7c: a member that left the game,
    // is an emblem, or is no longer in the expected origin zone stays where it
    // is (see `zone_move_member_cannot_move`).
    if zone_move_member_cannot_move(state, obj_id, ctx.origin) {
        return crate::game::zone_pipeline::ZoneMoveTerminalResult::Completed(
            crate::types::game_state::ZoneMoveCompletion::Remained,
        );
    }

    let from_zone = state
        .objects
        .get(&obj_id)
        .map(|o| o.zone)
        .unwrap_or(Zone::Battlefield);

    // CR 110.2a: `enters_under_player` was pre-resolved at resolver entry;
    // pass it straight to the zone-move pipeline so replacement effects see
    // the correct controller without re-evaluating the `ControllerRef`.
    // CR 708.2a + CR 708.3: thread the face-down profile through the
    // multi-target/direct-target loop so a "return it face down" move
    // (Yedora's dies trigger, target `TriggeringSource`) turns the returned
    // permanent face down with the effect's characteristics. `None` keeps the
    // normal face-up entry for every non-face-down move.
    // CR 614.12: entry modifications were resolved before the event
    // (`resolve_change_zone_member_entries`).
    let result = crate::game::zone_pipeline::execute_zone_move_with_terminal_and_controller(
        state,
        obj_id,
        from_zone,
        ctx.destination,
        ctx.source_id,
        ctx.duration.as_ref(),
        ctx.enter_transformed,
        member.enter_tapped,
        member.enters_attacking,
        attack_seat,
        ctx.enters_under_player,
        &member.enter_with_counters,
        ctx.face_down_profile.as_ref(),
        ctx.face_down_in_exile,
        // CR 611.2e + CR 614.12: the with-entry effect derived at the instruction's
        // resolver entry.
        ctx.with_entry_effect.as_deref(),
        // CR 303.4f: the instruction's host restriction, read by the host choice.
        ctx.host_restriction.as_deref(),
        event_members,
        ctx.track_exiled_by_source,
        ctx.library_placement.clone(),
        ctx.library_shuffle,
        ctx.enter_attached_to,
        Some(ctx.controller),
        // CR 608.2c: attribution follows the captured instruction performer,
        // not the controller-relative duration anchor above; entry ownership
        // keeps reading that controller.
        crate::game::zone_pipeline::MoveActors {
            performed_by: Some(ctx.performed_by),
            ownership_actor: Some(ctx.controller),
        },
        owner,
        exit_layers,
        events,
    );

    result
}

/// CR 701.20b + CR 701.20d: a population that puts a card already in the library at another
/// library position reorders the library; it is not a zone change and consults no replacement.
/// Such a population keeps the per-member delivery that settles the instruction's whole-library
/// reorder (`library_reorder`), so it is not staged.
pub(crate) fn population_reorders_the_library(
    state: &GameState,
    members: impl IntoIterator<Item = ObjectId>,
    destination: Zone,
) -> bool {
    destination == Zone::Library
        && members.into_iter().any(|id| {
            state
                .objects
                .get(&id)
                .is_some_and(|object| object.zone == Zone::Library)
        })
}

/// CR 608.2c + CR 614.12: build the exact per-member requests for one staged
/// ChangeZone population from the iteration context and the resolved member
/// entries. The request is the delivery authority; the producer's context is
/// only its source.
pub(crate) fn change_zone_member_requests(
    ctx: &ChangeZoneIterationCtx,
    members: &[ChangeZoneMemberEntry],
) -> Vec<crate::game::zone_pipeline::ZoneMoveRequest> {
    members
        .iter()
        .map(|member| {
            let mut request = crate::game::zone_pipeline::ZoneMoveRequest::effect(
                member.object_id,
                ctx.destination,
                ctx.source_id,
            );
            request.mods.enter_tapped = member.enter_tapped;
            request.mods.enters_attacking = member.enters_attacking;
            request.mods.enter_with_counters = member.enter_with_counters.clone();
            request.mods.enter_transformed = ctx.enter_transformed;
            request.mods.controller_override = ctx.enters_under_player;
            request.mods.face_down_profile = ctx.face_down_profile.clone();
            // The legacy mover passes `Silent` for this constructor.
            request.mods.chain_referent = crate::types::zones::ChainReferentIntent::Silent;
            request.mods.attach_to = ctx.enter_attached_to;
            // CR 611.2e + CR 614.12: the resolution's with-entry effect rides each request.
            request.mods.with_entry_effect = ctx.with_entry_effect.clone();
            // CR 303.4f: the instruction's host restriction rides each request.
            request.mods.host_restriction = ctx.host_restriction.clone();
            // CR 608.2c: attribution follows the captured instruction performer;
            // entry ownership (`EntryOwnership::ActorOwns`) keeps reading the
            // family controller, as the direct, mass and single-member paths do.
            request = request.actors(crate::game::zone_pipeline::MoveActors {
                performed_by: Some(ctx.performed_by),
                ownership_actor: Some(ctx.controller),
            });
            request.placement = ctx.library_placement.clone();
            // CR 701.24a: a terminal-shuffle move keeps its mode on every member.
            request.library_shuffle = ctx.library_shuffle;
            request.exile_links = crate::game::zone_pipeline::ExileLinkSpec {
                duration: ctx.duration.clone(),
                controller: Some(ctx.controller),
                tracking: if ctx.track_exiled_by_source {
                    ZoneDeliveryExileTracking::TrackBySource
                } else {
                    ZoneDeliveryExileTracking::None
                },
            };
            request.face_down_in_exile = ctx.face_down_in_exile;
            request
        })
        .collect()
}

struct BoundMoveInputs {
    origin: Option<Zone>,
    filter_controller: PlayerId,
    performer: PlayerId,
    track_exiled_by_source: bool,
}

struct MoveIterationOptions {
    face_down_profile: Option<crate::types::ability::FaceDownProfile>,
    with_entry_effect: Option<Box<crate::types::proposed_event::WithEntryEffect>>,
    library_placement: Option<LibraryPosition>,
    library_shuffle: LibraryShuffleMode,
    enter_attached_to: Option<AttachTarget>,
}

impl BoundMoveInputs {
    fn resolve(
        state: &GameState,
        ability: &ResolvedAbility,
        origin: Option<Zone>,
        target_filter: &TargetFilter,
    ) -> Self {
        let origin = expected_move_origin(state, origin, target_filter);
        let filter_controller =
            crate::game::effects::controller_for_relative_filter(state, ability, target_filter);
        let performer = instruction_performer(state, ability, filter_controller);
        let track_exiled_by_source = crate::game::exile_links::should_track_exiled_by_source(
            state,
            ability.source_id,
            ability,
        );
        Self {
            origin,
            filter_controller,
            performer,
            track_exiled_by_source,
        }
    }

    fn iteration(
        &self,
        ability: &ResolvedAbility,
        entry: EntryGateContext,
        options: MoveIterationOptions,
    ) -> ChangeZoneIterationCtx {
        ChangeZoneIterationCtx {
            source_id: ability.source_id,
            // CR 601.2c + CR 608.2c: announced targets are moved by the controller
            // who announced them (Froghemoth: "exile up to that many target cards
            // from their graveyard" is your exile, not theirs). Known limits, both
            // the same without this change: (1) this path also moves bound
            // referents that were not announced as targets, and a referent move
            // with a named subject still records the controller — Ghastlord of
            // Fugue's "That player exiles that card." and Knowledge Pool's "that
            // player exiles it" lower to `ChangeZone { target: ParentTarget |
            // TriggeringSource }`, which carries no actor; (2) under a
            // `player_scope` fan-out `ability.controller` is the seat
            // (`bind_scoped_seat`), so Battle at the Helvault's "For each player,
            // exile up to one target … that player controls" records each seat
            // rather than the Saga's controller (CR 608.2c).
            controller: ability.controller,
            performed_by: self.performer,
            origin: self.origin,
            destination: entry.destination,
            enter_transformed: entry.enter_transformed,
            enters_under_player: entry.controller_override,
            duration: ability.duration.clone(),
            track_exiled_by_source: self.track_exiled_by_source,
            face_down_in_exile: ability.context.face_down_in_exile,
            face_down_profile: options.face_down_profile,
            with_entry_effect: options.with_entry_effect,
            // CR 303.4f: a targeted ChangeZone names no host restriction.
            host_restriction: None,
            library_placement: options.library_placement,
            library_shuffle: options.library_shuffle,
            enter_attached_to: options.enter_attached_to,
        }
    }
}

pub(crate) struct ReturnDelivery {
    pub destination: Zone,
    pub controller: PlayerId,
}

/// CR 400.6 + CR 614.6: a replacement can change or prevent the proposed move.
pub(crate) fn bound_return_delivery(
    state: &GameState,
    ability: &ResolvedAbility,
    id: ObjectId,
    expected_controller: Option<PlayerId>,
) -> Option<ReturnDelivery> {
    use crate::game::{replacement, zone_pipeline, zones};
    use crate::types::ability::LibraryInstructionActor;
    use crate::types::proposed_event::TokenHostRequest;
    let Effect::ChangeZone {
        actor: LibraryInstructionActor::Controller,
        origin: Some(Zone::Graveyard),
        destination,
        target,
        owner_library: false,
        library_shuffle: library_shuffle @ LibraryShuffleMode::PerObject,
        enter_transformed: false,
        enters_under: _,
        enter_tapped: enter_tapped @ EtbTapState::Unspecified,
        enters_attacking: enters_attacking @ false,
        up_to: false,
        enter_with_counters,
        conditional_enter_with_counters,
        face_down_profile: face_down_profile @ None,
        enters_modified_if: enters_modified_if @ None,
    } = &ability.effect
    else {
        return None;
    };
    if !enter_with_counters.is_empty()
        || !conditional_enter_with_counters.is_empty()
        || !matches!(
            forward_result_entry_host_request(state, ability),
            TokenHostRequest::NotRequested
        )
    {
        return None;
    }
    let object = state.objects.get(&id)?;
    let requests = match destination {
        Zone::Hand => return_to_hand_slot_requests(state, ability),
        Zone::Battlefield => {
            // CR 303.4g: an Aura may stay in its zone. Leave host selection to resolution.
            if object.card_types.subtypes.iter().any(|s| s == "Aura")
                || !zones::can_enter_battlefield(state, id, false)
                || bound_move_members(state, ability, target) != [id]
                || zone_move_member_cannot_move(state, id, Some(Zone::Graveyard))
            {
                return None;
            }
            let entry = EntryGateContext::from_change_zone(state, ability)?;
            let spec = ChangeZoneEntrySpec {
                entry,
                source_id: ability.source_id,
                enter_with_counters: &[],
                conditional_enter_with_counters,
                enter_tapped: *enter_tapped,
                enters_attacking: *enters_attacking,
                enters_modified_if: enters_modified_if.as_ref(),
            };
            let binding = BoundMoveInputs::resolve(state, ability, Some(Zone::Graveyard), target);
            let ctx = binding.iteration(
                ability,
                entry,
                MoveIterationOptions {
                    face_down_profile: face_down_profile.clone(),
                    with_entry_effect: None,
                    library_placement: member_library_placement(
                        *destination,
                        None,
                        *library_shuffle,
                    ),
                    library_shuffle: *library_shuffle,
                    enter_attached_to: None,
                },
            );
            let member = resolve_change_zone_member_entry(state, Some(ability), &spec, id);
            change_zone_member_requests(&ctx, &[member])
        }
        Zone::Library | Zone::Graveyard | Zone::Stack | Zone::Exile | Zone::Command => return None,
    };
    let [request] = requests.as_slice() else {
        return None;
    };
    let proposal = zone_pipeline::single_move_proposal(state, request)?;
    let ProposedEvent::ZoneChange {
        object_id,
        to,
        controller_override,
        enter_with_counters,
        ..
    } = &proposal
    else {
        return None;
    };
    if *object_id != id
        || zones::horde_hand_redirect_destination(state, object.owner, *to) != *destination
        || *controller_override != expected_controller
        || !enter_with_counters.is_empty()
        || replacement::graveyard_return_may_be_replaced(state, &proposal)
    {
        return None;
    }
    Some(ReturnDelivery {
        destination: *destination,
        controller: controller_override.unwrap_or(object.owner),
    })
}

/// CR 608.2b + CR 400.7: the moves of one `ChangeZone { destination: Hand }` slot
/// of a joined return (`bounce::prepare_joined_return_run`), with the values
/// [`resolve_with_arrivals`] passes for a move to a hand. The entry and library
/// fields of the effect do not apply to that destination. An object that can no
/// longer make the move contributes none.
pub(super) fn return_to_hand_slot_requests(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Vec<crate::game::zone_pipeline::ZoneMoveRequest> {
    let Effect::ChangeZone {
        origin,
        destination: Zone::Hand,
        target,
        ..
    } = &ability.effect
    else {
        return Vec::new();
    };
    let BoundMoveInputs {
        origin: expected_origin,
        performer,
        track_exiled_by_source,
        ..
    } = BoundMoveInputs::resolve(state, ability, *origin, target);
    let tracking = if track_exiled_by_source {
        ZoneDeliveryExileTracking::TrackBySource
    } else {
        ZoneDeliveryExileTracking::None
    };
    bound_move_members(state, ability, target)
        .into_iter()
        .filter(|&id| !zone_move_member_cannot_move(state, id, expected_origin))
        .map(|id| {
            let mut request = crate::game::zone_pipeline::ZoneMoveRequest::effect(
                id,
                Zone::Hand,
                ability.source_id,
            )
            .actors(crate::game::zone_pipeline::MoveActors {
                performed_by: Some(performer),
                ownership_actor: Some(ability.controller),
            });
            // Read only when a replacement sends the card to exile instead.
            request.exile_links = crate::game::zone_pipeline::ExileLinkSpec {
                duration: None,
                controller: Some(ability.controller),
                tracking,
            };
            request.face_down_in_exile = ability.context.face_down_in_exile;
            request
        })
        .collect()
}

/// CR 401.4: Group object ids by owner in APNAP order for per-owner library
/// arrangement prompts.
pub(crate) fn group_object_ids_by_owner_apnap(
    state: &GameState,
    object_ids: &[ObjectId],
) -> Vec<(PlayerId, Vec<ObjectId>)> {
    use std::collections::HashMap;
    let mut by_owner: HashMap<PlayerId, Vec<ObjectId>> = HashMap::new();
    for &id in object_ids {
        let owner = state.objects[&id].owner;
        by_owner.entry(owner).or_default().push(id);
    }
    crate::game::players::apnap_order(state)
        .into_iter()
        .filter_map(|pid| by_owner.remove(&pid).map(|cards| (pid, cards)))
        .collect()
}

/// The only builder of an owner-arrangement prompt: the first prompt, each
/// next batch's prompt, and every departure republish come through here, so
/// the prompt actor is always the batch's `chooser()`.
fn mass_library_order_effect_zone_choice(
    batch: MassLibraryOrderBatch,
    source_id: ObjectId,
    library_position: crate::types::ability::LibraryPosition,
    track_exiled_by_source: bool,
    duration: Option<crate::types::ability::Duration>,
) -> WaitingFor {
    let choice_count = batch.members.len();
    let cards = batch
        .members
        .iter()
        .map(|member| member.identity.object_id)
        .collect();
    WaitingFor::EffectZoneChoice {
        prior_choices: Default::default(),
        performed_by: None,
        // CR 401.4 + CR 101.1: the arranger the instruction names, else the owner.
        player: batch.chooser(),
        cards,
        count: choice_count,
        min_count: choice_count,
        up_to: false,
        source_id,
        effect_kind: EffectKind::PutAtLibraryPosition,
        zone: Zone::Library,
        destination: None,
        enter_tapped: EtbTapState::Unspecified,
        enter_transformed: false,
        enters_under_player: None,
        enters_attacking: false,
        owner_library: false,
        track_exiled_by_source,
        face_down_in_exile: crate::types::ability::ExileConcealment::Public,
        face_down_profile: None,
        // CR 401.4: library placement, no battlefield entry.
        with_entry_effect: None,
        enter_with_counters: vec![],
        conditional_enter_with_counters: vec![],
        count_param: 0,
        library_position: Some(library_position),
        library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
        mass_library_order: Some(batch),
        is_cost_payment: false,
        enters_modified_if: None,
        duration,
        privacy_zones: None,
        entry_withheld: None,
    }
}

/// CR 731.2: a merged permanent is represented by its nonempty physical pile.
fn merged_components_of(object: &GameObject) -> Option<&[ObjectId]> {
    (!object.merged_components.is_empty()).then_some(object.merged_components.as_slice())
}

/// CR 731.2 + CR 731.3a: all physical components share the permanent's
/// pre-departure identity, regardless of which card represents it.
fn merged_departure_of(state: &GameState, id: ObjectId) -> Option<ObjectIncarnationRef> {
    state.battlefield.iter().find_map(|permanent_id| {
        let permanent = state.objects.get(permanent_id)?;
        let components = merged_components_of(permanent)?;
        (*permanent_id == id || components.contains(&id))
            .then(|| ObjectIncarnationRef::from_object(permanent))
    })
}

/// Freeze the exact object incarnation and origin that a
/// mass library-order prompt may arrange. This is deliberately captured before
/// the first selection is published; a later zone change creates a distinct
/// object even when the engine retains its object id.
fn snapshot_mass_library_order_batch(
    state: &GameState,
    owner: PlayerId,
    arranger: Option<PlayerId>,
    cards: Vec<ObjectId>,
) -> MassLibraryOrderBatch {
    MassLibraryOrderBatch {
        owner,
        arranger,
        members: cards
            .into_iter()
            .map(|object_id| {
                let object = &state.objects[&object_id];
                MassLibraryOrderMember {
                    identity: ObjectIncarnationRef::from_object(object),
                    origin: object.zone,
                    departing_permanent: merged_departure_of(state, object_id),
                }
            })
            .collect(),
    }
}

/// CR 400.7 + CR 401.4: whether a frozen arrangement member is still the object
/// the instruction found: the same incarnation, still in the zone it occupied
/// when its owner's batch was frozen, and still owned by that batch's owner.
pub(crate) fn mass_library_order_member_is_current(
    state: &GameState,
    owner: PlayerId,
    member: &MassLibraryOrderMember,
) -> bool {
    state
        .objects
        .get(&member.identity.object_id)
        .is_some_and(|object| {
            object.incarnation == member.identity.incarnation
                && object.zone == member.origin
                && object.owner == owner
        })
}

/// The members of `batch` that are still current, in their frozen order.
fn live_mass_library_order_batch(
    state: &GameState,
    batch: &MassLibraryOrderBatch,
) -> MassLibraryOrderBatch {
    MassLibraryOrderBatch {
        owner: batch.owner,
        arranger: batch.arranger,
        members: batch
            .members
            .iter()
            .filter(|member| mass_library_order_member_is_current(state, batch.owner, member))
            .cloned()
            .collect(),
    }
}

/// The instruction an owner-arrangement prompt answers. These fields bind a
/// collected carrier to the arrangement that created it.
pub(crate) struct OwnerArrangementInstruction<'a> {
    pub source_id: ObjectId,
    pub library_position: &'a LibraryPosition,
    pub track_exiled_by_source: bool,
    pub duration: Option<&'a Duration>,
}

/// CR 608.2c + CR 401.4: whether `pending` belongs to the arrangement whose
/// prompt names `instruction`.
pub(crate) fn owner_arrangement_carrier_binds(
    state: &GameState,
    pending: &PendingMassLibraryOrderChoice,
    instruction: &OwnerArrangementInstruction,
) -> bool {
    pending.source_id == instruction.source_id
        && pending.library_position == *instruction.library_position
        && pending.track_exiled_by_source == instruction.track_exiled_by_source
        && pending.duration.as_ref() == instruction.duration
        && pending.resolving_entry.is_none_or(|entry| {
            state
                .resolving_stack_entry
                .as_ref()
                .is_some_and(|resolving| resolving.id == entry)
        })
}

/// The result of recording one owner's library order.
pub(crate) enum OwnerLibraryOrderProgress {
    /// The next owner's batch in APNAP order is prompted; nothing has moved.
    /// Carries the player the published prompt names: the batch's `chooser()`,
    /// or the elector of its arranger (CR 800.4g).
    NextOwner(PlayerId),
    /// Every owner has chosen: the complete arrangement, as APNAP owner
    /// segments each in that owner's order, to be moved as one batch.
    Complete(Vec<MassLibraryOrderBatch>),
}

/// CR 101.4 + CR 401.4: record one owner's arrangement. Owners choose in APNAP
/// order and nothing moves until the last owner has chosen ("Then the actions
/// happen simultaneously"), so the complete arrangement is returned for one
/// zone-change batch. `owner` and `arranger` identify the answered batch: whose
/// cards were arranged, and the player the instruction named to arrange them
/// (`None` = that owner, CR 401.4).
pub(crate) fn submit_owner_library_order(
    state: &mut GameState,
    owner: PlayerId,
    arranger: Option<PlayerId>,
    instruction: &OwnerArrangementInstruction,
    chosen: &[ObjectId],
) -> OwnerLibraryOrderProgress {
    // Keep the answered prompt's frozen identities and departure references;
    // resnapshotting a logical selection must not manufacture component ranks.
    let submitted = match &state.waiting_for {
        WaitingFor::EffectZoneChoice {
            mass_library_order: Some(batch),
            source_id,
            library_position: Some(position),
            track_exiled_by_source,
            duration,
            ..
        } if batch.owner == owner
            && batch.arranger == arranger
            && *source_id == instruction.source_id
            && position == instruction.library_position
            && *track_exiled_by_source == instruction.track_exiled_by_source
            && duration.as_ref() == instruction.duration =>
        {
            MassLibraryOrderBatch {
                owner,
                arranger,
                members: chosen
                    .iter()
                    .map(|id| {
                        batch
                            .members
                            .iter()
                            .find(|member| member.identity.object_id == *id)
                            .expect("validated owner order selects only frozen members")
                            .clone()
                    })
                    .collect(),
            }
        }
        _ => snapshot_mass_library_order_batch(state, owner, arranger, chosen.to_vec()),
    };
    let carrier = state.pending_mass_library_order_choice.take();
    // CR 608.2c: a carrier of another instruction or resolution is discarded, never merged.
    let Some(mut pending) =
        carrier.filter(|pending| owner_arrangement_carrier_binds(state, pending, instruction))
    else {
        return OwnerLibraryOrderProgress::Complete(vec![submitted]);
    };
    if pending.remaining_batches.is_empty() {
        // CR 400.7: a collected member that changed zones is a new object the instruction no longer finds.
        let mut arranged: Vec<MassLibraryOrderBatch> = pending
            .arranged_batches
            .iter()
            .map(|batch| live_mass_library_order_batch(state, batch))
            .collect();
        arranged.push(submitted);
        return OwnerLibraryOrderProgress::Complete(arranged);
    }
    pending.arranged_batches.push(submitted);
    OwnerLibraryOrderProgress::NextOwner(open_next_owner_library_order(state, pending))
}

/// CR 731.3a: order departures by the first occurrence of each represented
/// permanent, before applying the instruction's insertion-direction reversal.
pub(crate) fn fold_physical_order_to_departures(
    batches: &[MassLibraryOrderBatch],
) -> Vec<ObjectId> {
    let mut departures = Vec::new();
    for member in batches.iter().flat_map(|batch| &batch.members) {
        let id = member
            .departing_permanent
            .unwrap_or(member.identity)
            .object_id;
        if !departures.contains(&id) {
            departures.push(id);
        }
    }
    departures
}

/// CR 400.7 + CR 731.3a: only a complete, still-current physical population
/// supplies component ranks. A logical permanent selection does not rank its
/// unselected components, and must not be expanded after submission.
pub(crate) fn submitted_owner_order_is_physical(
    state: &GameState,
    batches: &[MassLibraryOrderBatch],
) -> bool {
    batches.iter().all(|batch| {
        batch.members.iter().all(|member| {
            if !mass_library_order_member_is_current(state, batch.owner, member)
                || merged_departure_of(state, member.identity.object_id)
                    != member.departing_permanent
            {
                return false;
            }
            let Some(departure) = member.departing_permanent else {
                return true;
            };
            let Some(permanent) = state.objects.get(&departure.object_id) else {
                return false;
            };
            ObjectIncarnationRef::from_object(permanent) == departure
                && permanent.merged_components.iter().all(|component| {
                    let Some(object) = state.objects.get(component) else {
                        return false;
                    };
                    batches
                        .iter()
                        .filter(|submitted| submitted.owner == object.owner)
                        .flat_map(|submitted| &submitted.members)
                        .filter(|submitted| {
                            submitted.identity == ObjectIncarnationRef::from_object(object)
                                && submitted.origin == object.zone
                                && submitted.departing_permanent == Some(departure)
                        })
                        .count()
                        == 1
                })
        })
    })
}

/// CR 401.4 + CR 731.3a: the submitted physical order remains the one order
/// authority while the folded permanent and its component child are delivered.
pub(crate) fn submitted_owner_arrangements(
    batches: Vec<MassLibraryOrderBatch>,
    position: &LibraryPosition,
) -> Vec<crate::types::game_state::StagedLibraryArrangement> {
    match position {
        LibraryPosition::Top | LibraryPosition::Bottom | LibraryPosition::NthFromTop { .. } => {}
        LibraryPosition::BeneathTop { .. } | LibraryPosition::RandomWithinTop { .. } => {
            return Vec::new();
        }
    }
    batches
        .into_iter()
        .filter_map(|mut batch| {
            batch.arranger = None;
            batch
                .members
                .retain(|member| member.origin != Zone::Library);
            // CR 401.4: ordinary numbered prompts retain their established
            // repeated-insertion mapping through the derived group. Only a
            // physical-component order must override that mapping with a seed.
            if matches!(position, LibraryPosition::NthFromTop { .. })
                && batch
                    .members
                    .iter()
                    .all(|member| member.departing_permanent.is_none())
            {
                return None;
            }
            (!batch.members.is_empty()).then(|| {
                crate::types::game_state::StagedLibraryArrangement {
                    position: crate::types::game_state::StagedArrangementPlacement::Library(
                        position.clone(),
                    ),
                    batch,
                    status: crate::types::game_state::StagedArrangementStatus::Submitted,
                }
            })
        })
        .collect()
}

/// CR 401.4 + CR 101.4: open the owners' arrangement of cards an effect puts
/// into one library position at the same time — one EffectZoneChoice per owner
/// in APNAP order; each owner orders only their own cards. Nothing moves until
/// every owner has chosen (CR 101.4). The slot is always written, so a carrier
/// from another instruction cannot survive into this one.
///
/// CR 101.1: an instruction that orders the cards itself names the arranger.
/// `arranger` is that player, resolved at resolution (CR 608.2d) and written
/// onto every batch here (later batches copy it); after that, only an election
/// rewrites it (`answer_substitute_arranger`, CR 800.4g + CR 800.4h). `None`
/// leaves each library's owner arranging (CR 401.4).
pub(crate) fn open_owner_library_arrangement(
    state: &mut GameState,
    owner_batches: Vec<(PlayerId, Vec<ObjectId>)>,
    arranger: Option<PlayerId>,
    source_id: ObjectId,
    library_position: LibraryPosition,
    track_exiled_by_source: bool,
    duration: Option<Duration>,
) {
    // CR 401.4 + CR 731.3a: owners arrange physical cards, not the
    // permanents that represented them on the battlefield.
    let owner_batches = if library_position.is_owner_arrangeable() {
        let physical: Vec<ObjectId> = owner_batches
            .into_iter()
            .flat_map(|(_, ids)| ids)
            .flat_map(|id| {
                let components = merged_components_of(&state.objects[&id]);
                std::iter::once(id)
                    .filter(move |_| components.is_none())
                    .chain(components.into_iter().flatten().copied())
            })
            .collect();
        group_object_ids_by_owner_apnap(state, &physical)
    } else {
        owner_batches
    };
    let (first_owner, first_cards) = owner_batches
        .first()
        .expect("an owner library arrangement requires at least one owner batch")
        .clone();
    let remaining_batches: Vec<_> = owner_batches
        .into_iter()
        .skip(1)
        .map(|(owner, cards)| snapshot_mass_library_order_batch(state, owner, arranger, cards))
        .collect();
    let first = snapshot_mass_library_order_batch(state, first_owner, arranger, first_cards);
    let has_queued_batches = !remaining_batches.is_empty();
    let pending = Box::new(PendingMassLibraryOrderChoice {
        source_id,
        library_position: library_position.clone(),
        track_exiled_by_source,
        duration: duration.clone(),
        remaining_batches: PendingMassLibraryOrderBatches::Typed(remaining_batches),
        arranged_batches: Vec::new(),
        resolving_entry: state.resolving_stack_entry.as_ref().map(|entry| entry.id),
        arranger_election: None,
    });
    if departed_named_arranger(state, &first).is_some() {
        // CR 608.2m + CR 800.4g + CR 800.4h: a departed controller's resolution reached this instruction; another player is elected to arrange.
        open_arranger_election(state, first, pending);
        return;
    }
    state.pending_mass_library_order_choice = has_queued_batches.then_some(pending);
    state.set_waiting_for(mass_library_order_effect_zone_choice(
        first,
        source_id,
        library_position,
        track_exiled_by_source,
        duration,
    ));
}

/// CR 101.1 + CR 800.4g: the arranger this batch's instruction named, when that
/// player has left the game — the batch cannot be put to them. `None` for an
/// owner-arranged batch (a departed owner's cards left the game with them,
/// CR 800.4a) or a named arranger still in the game.
fn departed_named_arranger(state: &GameState, batch: &MassLibraryOrderBatch) -> Option<PlayerId> {
    batch
        .arranger
        .filter(|arranger| !crate::game::players::is_alive(state, *arranger))
}

/// CR 800.4g + CR 800.4h + CR 608.2m: the object whose instruction named
/// `batch`'s arranger keeps resolving after that player has left the game
/// (CR 608.2m). The controller of the object — or, when the controller has
/// left too, the next player in turn order after them — elects the player who
/// arranges `batch`, which waits in the carrier until the election is answered
/// (`answer_substitute_arranger`). Every election, a re-election included,
/// reads the object's controller now — live while it is on the stack,
/// last-known once it has left (`stack::resolving_object_controller`) — never
/// the caster baked into the carrier, nor a departed nominee. The only
/// publisher of a `SubstituteArranger` prompt and of `arranger_election`.
/// Returns the elector.
fn open_arranger_election(
    state: &mut GameState,
    batch: MassLibraryOrderBatch,
    mut pending: Box<PendingMassLibraryOrderChoice>,
) -> PlayerId {
    let entry = state.resolving_stack_entry.as_ref().expect(
        "an arrangement naming its arranger resolves from a stack object: its targets were \
         announced as it was put on the stack (CR 601.2c + CR 602.2b + CR 603.3d)",
    );
    let ability = entry
        .ability()
        .expect("the resolving object carries the instruction that named the arranger")
        .clone();
    let election = crate::game::players::substitute_chooser_election(state, entry);
    pending.arranger_election = Some(batch);
    state.set_waiting_for(WaitingFor::ChooseFromZoneOpponentChooser {
        prior_choices: Default::default(),
        player: election.elector,
        candidates: election.candidates,
        ability: Box::new(ability),
        purpose: ZoneOpponentChooserPurpose::SubstituteArranger,
        outside_game_subset: None,
        suspended_vote: None,
        suspended_auction: None,
    });
    state.pending_mass_library_order_choice = Some(pending);
    election.elector
}

/// CR 800.4g: the election's answer — the elected player arranges the batch
/// whose named arranger left. Bound to that batch only (CR 401.4: each owner's
/// arrangement is its own choice); its ordering prompt is published. Returns
/// the elected player.
pub(crate) fn answer_substitute_arranger(
    state: &mut GameState,
    prompt_ability: &ResolvedAbility,
    elected: PlayerId,
) -> Result<PlayerId, EffectError> {
    if !crate::game::players::is_alive(state, elected) {
        return Err(EffectError::InvalidParam(format!(
            "{elected:?} has left the game and cannot be elected"
        )));
    }
    let awaits_election = state
        .pending_mass_library_order_choice
        .as_ref()
        .is_some_and(|pending| {
            pending.arranger_election.is_some()
                && pending.source_id == prompt_ability.source_id
                && pending.resolving_entry.is_none_or(|entry| {
                    state
                        .resolving_stack_entry
                        .as_ref()
                        .is_some_and(|resolving| resolving.id == entry)
                })
        });
    if !awaits_election {
        return Err(EffectError::InvalidParam(
            "no owner library arrangement awaits this arranger election".to_string(),
        ));
    }
    let mut pending = state
        .pending_mass_library_order_choice
        .take()
        .expect("the awaiting carrier was just read");
    let mut batch = pending
        .arranger_election
        .take()
        .expect("the awaiting carrier holds its election batch");
    // CR 800.4g: the elected player makes that choice.
    batch.arranger = Some(elected);
    state.set_waiting_for(mass_library_order_effect_zone_choice(
        batch,
        pending.source_id,
        pending.library_position.clone(),
        pending.track_exiled_by_source,
        pending.duration.clone(),
    ));
    state.pending_mass_library_order_choice = (!pending.remaining_batches.is_empty()
        || !pending.arranged_batches.is_empty())
    .then_some(pending);
    Ok(elected)
}

/// CR 401.4 + CR 101.4: surface the next queued owner's `EffectZoneChoice`.
/// The carrier is always stored back, even once its queue is empty, because it
/// still holds the orders already collected for the one simultaneous move.
/// Returns the player the published prompt names: the batch's `chooser()`, or
/// the elector when its named arranger has left.
fn open_next_owner_library_order(
    state: &mut GameState,
    mut pending: Box<PendingMassLibraryOrderChoice>,
) -> PlayerId {
    let batch = match &mut pending.remaining_batches {
        PendingMassLibraryOrderBatches::Typed(batches) => (!batches.is_empty())
            .then(|| batches.remove(0))
            .expect("a next owner library order requires a queued owner batch"),
        PendingMassLibraryOrderBatches::Legacy(batches) => {
            let (owner, cards) = (!batches.is_empty())
                .then(|| batches.remove(0))
                .expect("a next owner library order requires a queued owner batch");
            // Legacy tuple queues did not record identity/origin. The strict legacy
            // admission gate accepted the CURRENT prompt only after proving every
            // member still occupies its old battlefield origin; snapshot the next
            // batch before publishing it so every later interaction is typed.
            // Legacy queues predate the arranger: each was owner-arranged.
            snapshot_mass_library_order_batch(state, owner, None, cards)
        }
    };
    // CR 800.4g + CR 800.4h: a queued batch whose named arranger has left is elected before it is prompted.
    if departed_named_arranger(state, &batch).is_some() {
        return open_arranger_election(state, batch, pending);
    }
    let chooser = batch.chooser();
    state.set_waiting_for(mass_library_order_effect_zone_choice(
        batch,
        pending.source_id,
        pending.library_position.clone(),
        pending.track_exiled_by_source,
        pending.duration.clone(),
    ));
    state.pending_mass_library_order_choice = Some(pending);
    chooser
}

/// Keep only the still-current members of `batches`, dropping emptied batches.
fn retain_live_mass_library_order_batches(
    state: &GameState,
    batches: &mut Vec<MassLibraryOrderBatch>,
) {
    *batches = batches
        .iter()
        .map(|batch| live_mass_library_order_batch(state, batch))
        .filter(|batch| !batch.members.is_empty())
        .collect();
}

fn prune_owner_arrangement_carrier(state: &GameState, pending: &mut PendingMassLibraryOrderChoice) {
    // CR 800.4a + CR 400.7: a departed owner's cards left the game with them, and an object exiled with its departed controller is a new object; neither remains in the arrangement.
    match &mut pending.remaining_batches {
        PendingMassLibraryOrderBatches::Typed(batches) => {
            retain_live_mass_library_order_batches(state, batches);
        }
        PendingMassLibraryOrderBatches::Legacy(batches) => {
            batches.retain(|(owner, _)| crate::game::players::is_alive(state, *owner))
        }
    }
    retain_live_mass_library_order_batches(state, &mut pending.arranged_batches);
}

/// How an open owner library arrangement continues after a player leaves.
pub(crate) enum OwnerLibraryArrangementReconciliation {
    /// The open prompt still names exactly its live members.
    Unchanged,
    /// `waiting_for` now holds this player's prompt: a batch's ordering prompt
    /// or the election of its arranger.
    Prompted(PlayerId),
    /// `waiting_for` holds `chooser`'s prompt over `cards`; submitting `cards`
    /// completes the arrangement as one simultaneous move. `chooser` may have
    /// left the game; an empty `cards` completes the instruction with nothing
    /// moved.
    Settle {
        chooser: PlayerId,
        cards: Vec<ObjectId>,
    },
    /// The open prompt is not a current-shape prompt of this arrangement and its
    /// actor has left, so nothing can continue the collected orders; the carrier
    /// is dropped without completion. A current-shape prompt never reaches this:
    /// its instruction completes through `Settle` even when its last chooser has
    /// left. A finished game clears the carrier in elimination's GameOver branch.
    Retired,
}

/// CR 800.4a + CR 101.4 + CR 401.4: reconcile an open owner library arrangement
/// with the players and objects still in the game after a departure. The only
/// departure authority for the carrier and its open prompt. An instruction whose
/// current-shape prompt is open always completes, even when its last chooser has
/// left.
///
/// CR 800.4g + CR 800.4h: when the arranger the instruction named has left while
/// a batch still has cards to arrange, the controller of the object — or the
/// next player in turn order after them — elects the player who arranges that
/// batch; an open election is itself reconciled here.
pub(crate) fn reconcile_owner_library_arrangement(
    state: &mut GameState,
) -> OwnerLibraryArrangementReconciliation {
    // CR 800.4g + CR 800.4h + CR 800.4a: an open arranger election is reconciled like the prompt it stands for.
    if let Some(reconciled) = reconcile_open_arranger_election(state) {
        return reconciled;
    }
    let WaitingFor::EffectZoneChoice {
        player: chooser,
        source_id,
        track_exiled_by_source,
        library_position: Some(library_position),
        mass_library_order: Some(current),
        duration,
        ..
    } = &state.waiting_for
    else {
        // Every state that is not an owner-arrangement prompt, a legacy-shaped
        // prompt included, carries no member provenance to reconcile.
        let Some(mut pending) = state.pending_mass_library_order_choice.take() else {
            return OwnerLibraryArrangementReconciliation::Unchanged;
        };
        prune_owner_arrangement_carrier(state, &mut pending);
        if state
            .waiting_for
            .acting_player()
            .is_some_and(|player| !crate::game::players::is_alive(state, player))
        {
            return OwnerLibraryArrangementReconciliation::Retired;
        }
        state.pending_mass_library_order_choice = Some(pending);
        return OwnerLibraryArrangementReconciliation::Unchanged;
    };
    let chooser = *chooser;
    let source_id = *source_id;
    let track_exiled_by_source = *track_exiled_by_source;
    let library_position = library_position.clone();
    let duration = duration.clone();
    let current = current.clone();

    let instruction = OwnerArrangementInstruction {
        source_id,
        library_position: &library_position,
        track_exiled_by_source,
        duration: duration.as_ref(),
    };
    let carrier = state.pending_mass_library_order_choice.take();
    let mut pending =
        carrier.filter(|pending| owner_arrangement_carrier_binds(state, pending, &instruction));
    if let Some(pending) = pending.as_mut() {
        prune_owner_arrangement_carrier(state, pending);
    }
    let live = live_mass_library_order_batch(state, &current);
    if !live.members.is_empty() {
        // CR 800.4a + CR 800.4g + CR 800.4h + CR 608.2m: the named arranger left while cards remain to arrange; the resolution continues, and another player is elected to arrange them.
        if departed_named_arranger(state, &live).is_some() {
            let pending = pending.unwrap_or_else(|| {
                Box::new(PendingMassLibraryOrderChoice {
                    source_id,
                    library_position: library_position.clone(),
                    track_exiled_by_source,
                    duration: duration.clone(),
                    remaining_batches: PendingMassLibraryOrderBatches::Typed(Vec::new()),
                    arranged_batches: Vec::new(),
                    resolving_entry: state.resolving_stack_entry.as_ref().map(|entry| entry.id),
                    arranger_election: None,
                })
            });
            return OwnerLibraryArrangementReconciliation::Prompted(open_arranger_election(
                state, live, pending,
            ));
        }
        state.pending_mass_library_order_choice = pending;
        if live == current {
            return OwnerLibraryArrangementReconciliation::Unchanged;
        }
        state.set_waiting_for(mass_library_order_effect_zone_choice(
            live,
            source_id,
            library_position,
            track_exiled_by_source,
            duration,
        ));
        return OwnerLibraryArrangementReconciliation::Prompted(chooser);
    }

    reconcile_emptied_owner_batch(
        state,
        pending,
        live,
        source_id,
        library_position,
        track_exiled_by_source,
        duration,
    )
}

/// CR 800.4g + CR 800.4h + CR 800.4a: reconcile an open arranger election after
/// a departure; `None` when no election is open. The held batch is pruned to its
/// still-current members: while any remain, the election is raised again
/// against the players still in the game (its elector and candidates are
/// recomputed from the object's controller); when none remain — the owner left
/// with their cards — the arrangement continues exactly as for an emptied
/// ordering prompt.
fn reconcile_open_arranger_election(
    state: &mut GameState,
) -> Option<OwnerLibraryArrangementReconciliation> {
    let election_is_open = matches!(
        state.waiting_for,
        WaitingFor::ChooseFromZoneOpponentChooser {
            purpose: ZoneOpponentChooserPurpose::SubstituteArranger,
            ..
        }
    ) && state
        .pending_mass_library_order_choice
        .as_ref()
        .is_some_and(|pending| pending.arranger_election.is_some());
    if !election_is_open {
        return None;
    }
    let mut pending = state
        .pending_mass_library_order_choice
        .take()
        .expect("the open election's carrier was just read");
    prune_owner_arrangement_carrier(state, &mut pending);
    let batch = pending
        .arranger_election
        .take()
        .expect("the open election's carrier holds its batch");
    let live = live_mass_library_order_batch(state, &batch);
    if !live.members.is_empty() {
        return Some(OwnerLibraryArrangementReconciliation::Prompted(
            open_arranger_election(state, live, pending),
        ));
    }
    let source_id = pending.source_id;
    let library_position = pending.library_position.clone();
    let track_exiled_by_source = pending.track_exiled_by_source;
    let duration = pending.duration.clone();
    Some(reconcile_emptied_owner_batch(
        state,
        Some(pending),
        live,
        source_id,
        library_position,
        track_exiled_by_source,
        duration,
    ))
}

/// The arrangement after the batch at hand — an ordering prompt's or an open
/// election's — has no member left to arrange (`live` is empty).
fn reconcile_emptied_owner_batch(
    state: &mut GameState,
    pending: Option<Box<PendingMassLibraryOrderChoice>>,
    live: MassLibraryOrderBatch,
    source_id: ObjectId,
    library_position: LibraryPosition,
    track_exiled_by_source: bool,
    duration: Option<Duration>,
) -> OwnerLibraryArrangementReconciliation {
    // CR 800.4a: the current owner has nothing left to arrange; CR 101.4: the next owner chooses, or the collected arrangement happens.
    if let Some(mut pending) = pending {
        if !pending.remaining_batches.is_empty() {
            return OwnerLibraryArrangementReconciliation::Prompted(open_next_owner_library_order(
                state, pending,
            ));
        }
        if let Some(last) = pending.arranged_batches.pop() {
            let chooser = last.chooser();
            let cards = last
                .members
                .iter()
                .map(|member| member.identity.object_id)
                .collect();
            state.pending_mass_library_order_choice = Some(pending);
            state.set_waiting_for(mass_library_order_effect_zone_choice(
                last,
                source_id,
                library_position,
                track_exiled_by_source,
                duration,
            ));
            return OwnerLibraryArrangementReconciliation::Settle { chooser, cards };
        }
    }
    // CR 608.2c + CR 608.2m + CR 800.4a: nothing is left for anyone to arrange. The
    // departure took the leaver's owned cards out of the arrangement, but the
    // resolution under way continues (CR 608.2m), so the instruction completes with
    // nothing moved — whether or not its last chooser is still in the game — and
    // the resolution goes on to its remaining instructions before any player
    // receives priority (CR 117.2e).
    let chooser = live.chooser();
    state.set_waiting_for(mass_library_order_effect_zone_choice(
        live,
        source_id,
        library_position,
        track_exiled_by_source,
        duration,
    ));
    OwnerLibraryArrangementReconciliation::Settle {
        chooser,
        cards: Vec::new(),
    }
}

/// CR 608.2b-c + CR 731.3c: the objects the selected-object owner-library move
/// acts on (`effects::is_selected_owner_library_shuffle_operation`): its bound
/// selection, with a merged permanent's recorded successors. `Ok(None)` when
/// the node is not that operation, or its binding names the library's player
/// rather than objects. Shared by the resolver and the stack reader
/// (`stack_reach`), so both act on the same population.
pub(crate) fn selected_owner_move_objects(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Result<Option<Vec<ObjectId>>, EffectError> {
    if !super::is_selected_owner_library_shuffle_operation(ability) {
        return Ok(None);
    }
    let Effect::ChangeZoneAll { target, .. } = &ability.effect else {
        return Ok(None);
    };
    let target_filter = target;
    let player_scope = change_zone_all_player_scope(state, ability, target_filter);
    // CR 608.2b-c: discriminate player entries before filtering objects.
    // Qualified slots are indexed in the original declaration, before
    // illegal or stale entries are removed.
    match target_filter {
        TargetFilter::ParentTarget if player_scope.is_some() => {
            if ability.targets.iter().any(|target| match target {
                TargetRef::Object(_) => true,
                TargetRef::Player(player) => Some(*player) != player_scope,
            }) {
                return Err(EffectError::InvalidParam(
                    "ambiguous owner-library parent binding".to_string(),
                ));
            }
            Ok(None)
        }
        TargetFilter::ParentTargetSlot { index }
            if matches!(
                crate::game::targeting::resolve_live_parent_slot_from_root(state, ability, *index),
                Some(TargetRef::Player(_))
            ) =>
        {
            Err(EffectError::InvalidParam(
                "owner-library object slot names a player".to_string(),
            ))
        }
        _ => {
            let objects = if ability.parent_target_missing_reason.is_some() {
                Vec::new()
            } else if matches!(target_filter, TargetFilter::PostReplacementDamageTarget) {
                // CR 615.5 + CR 608.2c: the replacement continuation's own
                // bound targets may name the damaging source; the prevented
                // event's live object referent is the moved permanent.
                state
                    .post_replacement_event_target()
                    .and_then(|target| match target {
                        TargetRef::Object(id) => Some(*id),
                        TargetRef::Player(_) => None,
                    })
                    .into_iter()
                    .collect()
            } else {
                crate::game::targeting::resolved_object_ids_for_filter(
                    state,
                    ability,
                    target_filter,
                )
            };
            // CR 731.3c: expand merged components only after binding the
            // actual referent; absent selections never fall back to source,
            // and a fresh selection (Riftsweeper) is not a departure.
            Ok(Some(crate::game::merge::expand_returned_merge_components(
                state,
                ability,
                objects,
                target_filter,
            )))
        }
    }
}

/// CR 608.2f + CR 108.4a: a mass move's members are processed in APNAP order of each
/// member's controller (its owner when it has none), then in id order, the engine's default
/// for the resolving controller's choice among one player's objects.
pub(crate) fn sort_mass_move_members(state: &GameState, members: &mut [ObjectId]) {
    members.sort_by_cached_key(|id| {
        let player = state.objects[id].controller_or_owner();
        (
            crate::game::triggers::trigger_apnap_rank(state, player),
            *id,
        )
    });
}

/// Move all objects matching the filter from `Origin` zone to `Destination` zone.
pub fn resolve_all(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    resolve_all_with_arrivals(state, ability, events, &mut None, &mut None)
}

pub(super) fn resolve_all_with_arrivals(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
    arrivals: &mut Option<Vec<crate::types::ability::BattlefieldArrival>>,
    parked_group: &mut Option<crate::types::identifiers::LogicalZoneChangeGroupId>,
) -> Result<(), EffectError> {
    // CR 610.3a / CR 610.3b: an "until" event that already occurred before this
    // mass move's initial zone change means nothing moves and no return link is
    // installed. That refusal is non-performance for this node's own "if you
    // do" rider (CR 118.12); `resolve_ability_chain` derives it from this same
    // predicate over the call's own event window, so no resolution-wide flag
    // is written here.
    if until_event_already_occurred(state, ability, events) {
        state.last_effect_count = Some(0);
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }
    // CR 400.3 + CR 701.23: When the target filter encodes multiple zones via
    // `InAnyZone`, scan their union; otherwise fall back to the explicit `origin`
    // (or `Battlefield`). Single-zone filters (`InZone` alone) preserve legacy
    // behavior — only the multi-zone shape opts into the union scan.
    let (
        origin_zones,
        dest_zone,
        target_filter,
        enter_tapped,
        enters_attacking,
        enter_with_counters,
        conditional_enter_with_counters,
        effect_library_position,
        library_shuffle,
        random_order,
        host_restriction,
    ) = match &ability.effect {
        Effect::ChangeZoneAll {
            actor: _,
            origin,
            destination,
            target,
            enters_under: _,
            enter_tapped,
            enters_attacking,
            enter_with_counters,
            conditional_enter_with_counters,
            face_down_profile: _,
            library_position,
            library_shuffle,
            random_order,
            host_restriction,
        } => {
            let scan_zones =
                change_zone_all_origin_zones_for_reader(state, *origin, target, Some(ability));
            // CR 122.1 + CR 122.1h: Resolve each `QuantityExpr` counter count
            // to a concrete u32 once, mirroring the single-object `ChangeZone`
            // arm. Every entering object receives these counters (e.g. a
            // finality counter on Shilgengar's mass return).
            let resolved_counters: Vec<(CounterType, u32)> = enter_with_counters
                .iter()
                .map(|(ct, qty)| {
                    let n =
                        crate::game::quantity::resolve_quantity_with_targets(state, qty, ability)
                            .max(0) as u32;
                    (ct.clone(), n)
                })
                .collect();
            (
                scan_zones,
                *destination,
                target.clone(),
                *enter_tapped,
                *enters_attacking,
                resolved_counters,
                conditional_enter_with_counters.clone(),
                library_position.clone(),
                *library_shuffle,
                *random_order,
                // CR 303.4f: the instruction's restriction on what an Aura it puts onto the
                // battlefield may be attached to, bound once here to this instruction's source
                // and controller and carried by every member's move and its pauses.
                host_restriction.as_ref().map(|filter| {
                    Box::new(crate::types::proposed_event::EntryHostRestriction {
                        filter: filter.clone(),
                        source_id: ability.source_id,
                        controller: ability.controller,
                    })
                }),
            )
        }
        _ => return Err(EffectError::MissingParam("ChangeZoneAll".to_string())),
    };
    let origin_zone = origin_zones[0];

    let member_library_placement =
        member_library_placement(dest_zone, effect_library_position.clone(), library_shuffle);

    // CR 400.6 + CR 400.3: `TargetFilter::Controller` / player-anaphor filters
    // in a mass zone-change reference a *player*, not a set of objects. Such
    // filters arise from phrases like "shuffle your hand into your library"
    // (Controller) or "that/target player puts all cards from their graveyard
    // into their library" (Player / ParentTarget / ParentTargetController).
    // Translate them here to "all cards owned by that player in the origin zone"
    // — the object-level matcher would otherwise reject them outright.
    let player_scope = change_zone_all_player_scope(state, ability, &target_filter);

    // CR 608.2c: only the explicit selected-object operation binds these
    // references as a population; other mass/player instructions keep their
    // established zone scan.
    let selected_objects = selected_owner_move_objects(state, ability)?;
    let selected_object_population = selected_objects.is_some();

    let filter_controller =
        crate::game::effects::controller_for_relative_filter(state, ability, &target_filter);
    let performer = instruction_performer(state, ability, filter_controller);
    let target_filter = owner_scoped_nonbattlefield_mass_filter(target_filter, &origin_zones);

    // Use a permissive default filter if the effect's target is None
    let effective_filter = if matches!(target_filter, crate::types::ability::TargetFilter::None) {
        crate::types::ability::TargetFilter::Typed(TypedFilter {
            type_filters: vec![crate::types::ability::TypeFilter::Permanent],
            controller: None,
            properties: vec![],
        })
    } else {
        crate::game::effects::resolved_object_filter(state, ability, &target_filter)
    };

    // CR 608.2c + CR 400.7: validate even with an empty origin and preserve
    // the producer's order as the input to random placement.
    let choice_members = if effective_filter == TargetFilter::ChoiceResult {
        Some(
            super::read_choice_result(state, ability)?
                .iter()
                .filter_map(|reference| {
                    state
                        .objects
                        .get(&reference.object_id)
                        .filter(|object| {
                            object.incarnation == reference.incarnation
                                && origin_zones.contains(&object.zone)
                                && object.is_card_population_member()
                        })
                        .map(|_| reference.object_id)
                })
                .collect::<Vec<_>>(),
        )
    } else {
        None
    };

    // CR 608.2c: Resolve the `TrackedSetId(0)` sentinel emitted by the parser for
    // inline "the exiled card[s]" continuations (e.g., Sword of Hearth and Home's
    // chain: exile creature → search land → return the exiled card). The
    // delayed-trigger resolver performs the same binding at delayed-trigger
    // creation time; inline chains must bind here so `ChangeZoneAll` scans the
    // correct set.
    let effective_filter =
        crate::game::targeting::resolve_tracked_set_sentinel(state, effective_filter);

    // CR 400.7 + CR 603.7c: This predicate must inspect the parser-preserved
    // anaphor before the firing-time binding below replaces it with the delayed
    // trigger's concrete referent.
    let tracked_members_name_parent_object = tracked_set_filter_names_parent_object(&target_filter);

    // A delayed `ChangeZone` that named its parent object is upgraded to a
    // tracked-set mass move. The pin distinguishes stale later incarnations;
    // this binding supplies the one immediate successor that the delayed return
    // is allowed to find in the tracked set.
    let effective_filter =
        if tracked_members_name_parent_object && !ability.target_incarnations.is_empty() {
            bind_delayed_parent_target_filter(&effective_filter, &ability.targets)
        } else {
            effective_filter
        };

    // CR 608.2c: Re-derive scan zones after the tracked-set sentinel binds —
    // the initial `origin`/`target` snapshot may have defaulted to the
    // battlefield before `chain_tracked_set_id` was populated (Zimone's
    // Experiment: kept cards live in the library until routed by type).
    let origin_zones = if matches!(&ability.effect, Effect::ChangeZoneAll { origin: None, .. }) {
        if let Some(zones) = tracked_set_member_zones(state, &effective_filter, Some(ability)) {
            zones
        } else if let Some(zones) = tracked_set_member_zones(state, &target_filter, Some(ability)) {
            zones
        } else {
            origin_zones
        }
    } else {
        origin_zones
    };
    let delayed_exile_return = origin_zones == [Zone::Exile] && dest_zone == Zone::Battlefield;

    let track_exiled_by_source =
        crate::game::exile_links::should_track_exiled_by_source(state, ability.source_id, ability);

    let enters_under_player: Option<PlayerId> = match &ability.effect {
        Effect::ChangeZoneAll { enters_under, .. } => {
            resolve_enters_under_player(state, ability, "ChangeZoneAll", enters_under.as_ref())?
        }
        _ => None,
    };

    // CR 708.2a + CR 708.3: Carry the face-down profile so each entering object
    // is turned face down before it enters the battlefield (Cyber-Controller:
    // "Put all creature cards milled this way onto the battlefield face down ...").
    let face_down_profile: Option<crate::types::ability::FaceDownProfile> = match &ability.effect {
        Effect::ChangeZoneAll {
            face_down_profile, ..
        } => face_down_profile.clone(),
        _ => None,
    };
    // CR 611.2e + CR 614.12: derived once at the instruction's resolver entry and carried by
    // every member's move and its pauses.
    let with_entry_effect = crate::game::effects::with_entry_effect(state, ability);
    // Collect matching object IDs from the origin zone.
    // Explicit filter-controller override (e.g., "creature that player controls")
    // — use `from_ability_with_controller` so target-inheriting predicates like
    // `FilterProp::SameNameAsParentTarget` can read the parent target out of
    // `ability.targets` while still honoring the remapped controller.
    let ctx = crate::game::filter::FilterContext::from_ability_with_controller(
        ability,
        filter_controller,
    );
    // CR 607.2a + CR 608.2h: bind linked-exile pile and created-token membership
    // once for this scan, not per candidate.
    let pile = crate::game::filter::scan_linked_pile(state, &effective_filter, &ctx);
    let last_created = crate::game::filter::scan_last_created(state, &effective_filter, &ctx);
    let ctx = ctx.scoped_to(&pile).scoped_to_last_created(&last_created);
    let mut matching: Vec<_> = if let Some(objects) = choice_members.or(selected_objects) {
        objects
    } else if let Some(player) = player_scope {
        // Player-scoped mass move: select every card in any of the origin zones
        // belonging to the target player, regardless of type.
        //
        // CR 110.1 + CR 108.3: Hand / library / graveyard / exile membership is
        // keyed by *owner*, not controller — only a card on the battlefield is a
        // permanent (CR 110.1) and thus has a controller; ownership (CR 108.3)
        // is the player who started the game with the card. A creature stolen
        // via Mind Control has its controller reset to the owner fallback by
        // `zones::apply_zone_exit_cleanup` on the way into the graveyard
        // (`reset_for_battlefield_exit` does not reset controller itself; the
        // CR 109.4 reset alongside it in `apply_zone_exit_cleanup` does — the
        // stack/off-battlefield-exit counterpart to the layers pass's own
        // `battlefield_phased_in_ids`-scoped reset for permanents still ON the
        // battlefield). Filtering by owner is therefore both rules-correct and
        // robust to any state divergence in a hand-built or serialized state.
        // For battlefield-origin
        // mass moves ("exile all permanents you control"), `obj.controller`
        // is authoritative, so we keep that filter for the battlefield case.
        state
            .objects
            .iter()
            .filter(|(_, obj)| {
                // CR 108.3 + CR 400.1 as modified by a shared-zone format: a card
                // in the scoped player's shared graveyard or library is theirs
                // whichever seat owns it.
                crate::game::filter::zone_axis_admits(
                    state,
                    (obj.zone != Zone::Battlefield).then_some(obj.zone),
                    player,
                    |seat| change_zone_all_player_scope_member_matches(obj, seat, &origin_zones),
                )
            })
            .map(|(id, _)| *id)
            .collect()
    } else {
        state
            .objects
            .iter()
            .filter(|(&id, obj)| {
                origin_zones.contains(&obj.zone)
                    // CR 108.2 + CR 109.1: a mass move out of exile moves
                    // cards; the CR 723.3c retained prepare copy is not one.
                    && obj.is_card_population_member()
                    && (if tracked_members_name_parent_object {
                        if delayed_exile_return {
                            target_pin_is_current_or_delayed_exile_successor(state, ability, id)
                        } else {
                            ability.target_pin_is_current(id, state)
                        }
                    } else {
                        // CR 400.7 + CR 603.7c: pins taken from the tracked set's own
                        // members at delayed-trigger creation; unpinned ids pass.
                        ability.target_pin_is_current(id, state)
                    })
                    && crate::game::filter::matches_target_filter_for_zone(
                        state,
                        id,
                        obj.zone,
                        &effective_filter,
                        &ctx,
                    )
            })
            .map(|(id, _)| *id)
            .collect()
    };
    // CR 608.2f: a scanned population, unlike a selected one, has no order of its own.
    if !selected_object_population {
        sort_mass_move_members(state, &mut matching);
    }
    // CR 731.2: absorbed cards represent one permanent, not additional
    // permanents that a battlefield-origin mass instruction can select.
    matching.retain(|id| !state.is_absorbed_merge_component(*id));
    // CR 607.2a + CR 603.7c + CR 731.3c: a linked return, or a delayed return of
    // the set an earlier instruction moved ("exile ~ … return it"), finds every
    // object an exiled merged permanent became.
    let matching = match &target_filter {
        TargetFilter::ExiledBySource
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::TrackedSetFiltered { .. } => {
            crate::game::merge::expand_returned_merge_components(
                state,
                ability,
                matching,
                &target_filter,
            )
        }
        _ => matching,
    };
    let matching: Vec<_> = if dest_zone == Zone::Exile {
        matching
            .into_iter()
            .filter(|id| {
                let acting_player = state
                    .objects
                    .get(id)
                    .map(|obj| obj.controller)
                    .unwrap_or(ability.controller);
                !crate::game::static_abilities::triggered_cause_sacrifice_or_exile_muzzled(
                    state,
                    ability,
                    *id,
                    acting_player,
                )
            })
            .collect()
    } else {
        matching
    };

    // CR 701.24c-e + CR 400.3: a mass owner-library shuffle publishes the full
    // matched population, including typed empty-set participants, before order
    // choices or the first zone-change replacement can run.
    if selected_object_population {
        super::publish_selected_owner_library_subjects(state, ability, &matching);
    } else {
        publish_finalized_owner_library_subjects(state, ability, &matching);
    }

    // Clean up consumed tracked set after scanning.
    if let TargetFilter::TrackedSet { id } = &effective_filter {
        // CR 608.2c: drop the consumed set's member-cause provenance in lockstep.
        crate::game::ledger::rewrite_tracked_set(state, *id, |row| {
            *row = crate::types::resolved_commands::TrackedSetRow::default();
        });
    }

    // CR 614.12 + CR 614.1c: the same snapshot also serves population-counting
    // as-enters replacements (Ascendant Acolyte), which must not count a
    // co-entrant's counters or presence.
    // CR 614.12a + CR 614.13a: when a mass entry brings in one or more devourers
    // simultaneously, snapshot the eligible pool BEFORE any co-entering member
    // enters — `state.objects` is unordered, so an ordinary co-arriver may be
    // processed before the devourer; capturing at devourer-entry time would then
    // wrongly include that already-entered co-arriver. Capture pre-loop (when the
    // battlefield is still the pre-entry set) so every co-arriver is excluded.
    // `is_none`-gated so a nested/resumed pass doesn't re-capture; cleared on the
    // event-completion paths below.
    crate::game::engine_replacement::capture_pre_entry_snapshot_for_entry(
        state,
        matching.iter().copied(),
        dest_zone,
    );

    // CR 401.4 + CR 614.6: mixed merged cohorts need their physical arrivals
    // approved before ordering. Other mass-order producers keep their existing
    // EffectZoneChoice path, including in-library reorders.
    let owner_orders = dest_zone == Zone::Library
        && effect_library_position.is_some()
        && !random_order
        && matching.len() > 1;
    let arrangement = if owner_orders
        && library_shuffle == LibraryShuffleMode::PerObject
        && effect_library_position
            .as_ref()
            .is_some_and(LibraryPosition::is_owner_arrangeable)
        && matching
            .iter()
            .any(|id| merged_components_of(&state.objects[id]).is_some())
        && !population_reorders_the_library(state, matching.iter().copied(), dest_zone)
    {
        ChangeZoneArrangementPlan::ArrangePhysicalLibraryArrivals
    } else {
        ChangeZoneArrangementPlan::OrdinaryDelivery
    };
    if owner_orders && arrangement == ChangeZoneArrangementPlan::OrdinaryDelivery {
        // `matching.len() > 1` guarantees at least one owner batch.
        let owner_batches = group_object_ids_by_owner_apnap(state, &matching);
        // CR 401.4: a mass move names no arranger; each owner orders their own.
        open_owner_library_arrangement(
            state,
            owner_batches,
            None,
            ability.source_id,
            effect_library_position
                .clone()
                .expect("library-order branch requires an explicit library position"),
            track_exiled_by_source,
            ability.duration.clone(),
        );
        return Ok(());
    }

    // CR 401.4: When placing objects on the bottom of a library "in a random
    // order", randomize the processing order so the final bottom-to-top sequence
    // is non-deterministic without shuffling the rest of the library. Top
    // placement remains ordered because repeated insertion at index 0 already
    // defines the final stack.
    let mut matching = matching;
    if random_order {
        use rand::seq::SliceRandom;
        matching.shuffle(state.rng.draw(RandomDraw::Placement));
    }
    // CR 603.6a + CR 614.12: resolve every member's entry replacement against
    // the same pre-event board before the first member moves. The concrete
    // records are then reused by staged delivery, sequential delivery, and all
    // pause/resume carriers.
    let entry_spec = ChangeZoneEntrySpec {
        entry: EntryGateContext {
            destination: dest_zone,
            controller_override: enters_under_player,
            enter_transformed: false,
        },
        source_id: ability.source_id,
        enter_with_counters: &enter_with_counters,
        conditional_enter_with_counters: &conditional_enter_with_counters,
        enter_tapped,
        enters_attacking,
        enters_modified_if: None,
    };
    let member_entries =
        resolve_change_zone_member_entries(state, Some(ability), &entry_spec, &matching);
    // CR 701.20d: the members are delivered one at a time, but the instruction
    // reorders the library once; settle reveal retirement for the whole set.
    // A CR 616.1 pause inside the loop hands the operation to the resume
    // carrier, so the drain that completes the instruction settles it.
    let mut library_reorder = (dest_zone == Zone::Library)
        .then(|| crate::game::zones::LibraryReorderOperation::begin(state, &matching));

    let mut moved_count: i32 = 0;
    let mut logical_zone_change_group = crate::game::triggers::allocate_logical_zone_change_group(
        state,
        &ZoneChangeAnnouncement::all(&matching, dest_zone),
    );
    let mut entrants =
        crate::game::zone_pipeline::SimultaneousEntrants::of(&logical_zone_change_group);
    let logical_group_event_start = events.len();
    // CR 608.2c + CR 731.3a: multiple objects, or the physical components of
    // one merged permanent, need staged ownership through a component pause.
    if (matching.len() >= 2
        || matching.iter().any(|id| {
            state
                .objects
                .get(id)
                .and_then(merged_components_of)
                .is_some()
        }))
        && !population_reorders_the_library(state, matching.iter().copied(), dest_zone)
    {
        let ctx = ChangeZoneIterationCtx {
            source_id: ability.source_id,
            controller: ability.controller,
            performed_by: performer,
            origin: None,
            destination: dest_zone,
            enter_transformed: false,
            enters_under_player,
            duration: ability.duration.clone(),
            track_exiled_by_source,
            face_down_in_exile: ability.context.face_down_in_exile,
            face_down_profile: face_down_profile.clone(),
            library_placement: member_library_placement.clone(),
            library_shuffle,
            enter_attached_to: None,
            with_entry_effect: with_entry_effect.clone(),
            host_restriction: host_restriction.clone(),
        };
        let requests = change_zone_member_requests(&ctx, &member_entries);
        let tail = crate::types::game_state::ChangeZoneBatchTail {
            group_id: logical_zone_change_group.logical_group_id,
            effect_kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            controller: ability.controller,
            destination: dest_zone,
            count: crate::types::game_state::ChangeZoneCountPolicy::MassAllMembers,
            arrangement,
            pending_return_result_producer: None,
            own_exile_links: if matches!(effective_filter, TargetFilter::ExiledBySource) {
                crate::types::game_state::OwnExileLinkSettlement::Consume
            } else {
                crate::types::game_state::OwnExileLinkSettlement::Retain
            },
            // CR 603.10 + CR 611.2e: see the targeted population above.
            entry_collector: crate::game::effects::entry_occurrence_collector(state, Some(ability)),
        };
        let group_id = tail.group_id;
        match crate::game::zone_pipeline::deliver_staged_change_zone_batch(
            state,
            requests,
            logical_zone_change_group,
            tail,
            ctx.origin,
            events,
        ) {
            crate::game::zone_pipeline::StagedChangeZoneOutcome::Paused => {
                *parked_group = Some(group_id);
                return Ok(());
            }
            crate::game::zone_pipeline::StagedChangeZoneOutcome::Settled { group, members } => {
                let settled = crate::types::game_state::change_zone_settled_facts(
                    &group,
                    &members,
                    &crate::types::game_state::ChangeZoneCountPolicy::MassAllMembers,
                    dest_zone,
                );
                if let Some(arrivals) = arrivals {
                    *arrivals = settled
                        .records
                        .iter()
                        .filter_map(crate::types::game_state::battlefield_arrival_from_record)
                        .collect();
                }
                state.last_effect_count = Some(settled.policy_count);
                if state
                    .active_change_zone_frame()
                    .is_some_and(|frame| frame.pending.is_none() && frame.awaiting_batch.is_none())
                {
                    let _ = state
                        .take_active_change_zone_frame()
                        .expect("completed ChangeZone owns the active frame");
                }
                events.push(GameEvent::EffectResolved {
                    kind: EffectKind::from(&ability.effect),
                    source_id: ability.source_id,
                    subject: None,
                });
                return Ok(());
            }
        }
    }
    crate::game::layers::flush_remote_ability_recipients_before_zone_exit(
        state,
        matching.iter().copied(),
    );
    for (i, obj_id) in matching.iter().enumerate() {
        let obj_id = *obj_id;
        let member_entry = &member_entries[i];
        // CR 400.3: Each object's actual current zone is the source zone for the
        // move. Single-zone callers pass `origin_zones = [zone]`; multi-zone
        // callers (e.g. "search graveyard, hand, and library") let each object's
        // own zone drive the move so per-zone replacements/triggers fire correctly.
        let per_object_origin = state
            .objects
            .get(&obj_id)
            .map(|o| o.zone)
            .unwrap_or(origin_zone);
        // Mass zone moves don't use enter_transformed; enter_tapped and
        // controller override are carried for "return ... tapped/under your
        // control" effects.
        // CR 122.1 + CR 122.1h: each object enters with the resolved counters
        // (e.g. a finality counter on Shilgengar's mass return).
        // CR 701.20b + CR 400.6: In-library reorders are not moves between zones;
        // classify same-library placement before anticipated capture.
        let is_same_library = per_object_origin == Zone::Library && dest_zone == Zone::Library;
        let anticipated_pause = if is_same_library {
            None
        } else {
            anticipated_zone_change_delivery(
                state,
                obj_id,
                dest_zone,
                ability.source_id,
                ability.context.face_down_in_exile,
            )
        };
        let delivery_start = events.len();
        let stack_depth_before_zone_move = state.resolution_stack.capture_child_boundary();
        let owner = change_zone_member_owner(
            logical_zone_change_group.logical_group_id,
            anticipated_pause.as_ref(),
        );
        match entrants.deliver_member(state, obj_id, |state| {
            crate::game::zone_pipeline::execute_zone_move_with_terminal_and_controller(
                state,
                obj_id,
                per_object_origin,
                dest_zone,
                ability.source_id,
                ability.duration.as_ref(),
                false,
                member_entry.enter_tapped,
                member_entry.enters_attacking,
                crate::game::zone_pipeline::PausedEntryAttackSeat::ResumingOwner,
                enters_under_player,
                &member_entry.enter_with_counters,
                face_down_profile.as_ref(),
                ability.context.face_down_in_exile,
                with_entry_effect.as_deref(),
                host_restriction.as_deref(),
                logical_zone_change_group.announced_members(),
                track_exiled_by_source,
                member_library_placement.clone(),
                library_shuffle,
                None,
                // CR 610.3: the return duration remains relative to the resolving
                // controller, independently of the subject performing the exile.
                Some(ability.controller),
                // CR 608.2c: the instruction's subject performs the move; entry
                // ownership keeps reading the controller.
                crate::game::zone_pipeline::MoveActors {
                    performed_by: Some(performer),
                    ownership_actor: Some(ability.controller),
                },
                owner,
                ExitLayersFlush::GroupAlreadyFlushed,
                events,
            )
        }) {
            crate::game::zone_pipeline::ZoneMoveTerminalResult::Completed(completion) => {
                logical_zone_change_group
                    .record_delivery_completion(obj_id, completion)
                    .expect("logical ChangeZoneAll member records its exact terminal outcome");
                moved_count += 1;
                // CR 400.7 + CR 608.2c: Track hand-origin exiles separately so
                // QuantityRef::ExiledFromHandThisResolution can resolve "draws a
                // card for each card exiled from their hand this way".
                if per_object_origin == Zone::Hand && dest_zone == Zone::Exile {
                    state.exiled_from_hand_this_resolution =
                        state.exiled_from_hand_this_resolution.saturating_add(1);
                }
                // CR 610.3: Consume ExileLink after successfully moving the object,
                // so check_exile_returns won't try to return it again.
                if matches!(effective_filter, TargetFilter::ExiledBySource) {
                    state.exile_links.retain(|link| link.exiled_id != obj_id);
                }
            }
            crate::game::zone_pipeline::ZoneMoveTerminalResult::NeedsChoice(player) => {
                let entry_target_choice = matches!(
                    state.waiting_for,
                    crate::types::game_state::WaitingFor::EntryAttackTargetChoice { .. }
                );
                // CR 614.12a + CR 614.13: a Devour as-enters sacrifice surfaced its
                // own `EffectZoneChoice` (or a counter-pause replacement choice).
                // Stash the unprocessed co-entering members so
                // `drain_pending_change_zone_iteration` resumes the mass move after
                // the player resolves this choice — without the stash, every member
                // after the first NeedsChoice would be silently dropped (issue #535
                // class). The drain owns the single trailing EffectResolved, so we do
                // NOT emit it here (mirrors the targeted loop's contract).
                //
                // CR 708.2a + CR 708.3: carry the face-down profile through the
                // resume carrier so resumed members of a face-down mass entry (the
                // Cyber-Controller class) still enter face down — the drain's mover
                // (`process_one_zone_move`) now reads it from the ctx.
                crate::game::triggers::append_and_collect_logical_zone_trigger_segment(
                    state,
                    &mut logical_zone_change_group,
                    &events[logical_group_event_start..],
                )
                .expect("paused ChangeZoneAll retains its explicit delivery prefix");
                *parked_group = Some(logical_zone_change_group.logical_group_id);
                let paused_current = (!entry_target_choice).then(|| {
                    crate::game::zone_pipeline::parked_member_boundary(
                        state,
                        logical_zone_change_group.logical_group_id,
                        anticipated_pause,
                        &events[delivery_start..],
                    )
                    .expect("replacement pause must retain its exact boundary")
                });
                state.push_change_zone_iteration_after_child(
                    crate::types::game_state::PendingChangeZoneIteration {
                        // CR 701.20d + CR 616.1: the whole-library reorder this
                        // instruction performs settles when the resumed tail
                        // completes.
                        library_reorder: library_reorder.take(),
                        pending_return_result_producer: None,
                        logical_zone_change_group,
                        paused_current,
                        // CR 122.1h: resumed members of a paused mass return still
                        // receive their counters (Shilgengar's finality counter).
                        // Per-member entry gates have already been resolved into concrete records,
                        // so pause/resume carries each member's full entry plan.
                        remaining: member_entries[i + 1..].to_vec(),
                        source_id: ability.source_id,
                        controller: ability.controller,
                        performed_by: performer,
                        origin: None,
                        destination: dest_zone,
                        enter_transformed: false,
                        enters_under_player,
                        duration: ability.duration.clone(),
                        track_exiled_by_source,
                        face_down_in_exile: ability.context.face_down_in_exile,
                        moved_count: Some(moved_count + i32::from(entry_target_choice)),
                        face_down_profile: face_down_profile.clone(),
                        with_entry_effect: with_entry_effect.clone(),
                        host_restriction: host_restriction.clone(),
                        library_placement: member_library_placement.clone(),
                        library_shuffle,
                        enter_attached_to: None,
                        effect_kind: EffectKind::from(&ability.effect),
                    },
                    stack_depth_before_zone_move,
                );
                crate::game::replacement::park_waiting_for(state, player);
                return Ok(());
            }
            crate::game::zone_pipeline::ZoneMoveTerminalResult::NeedsAuraAttachmentChoice => {
                // CR 303.4f + CR 614.13a: returning an Aura to the battlefield
                // surfaces a host-choice prompt (the `ReturnAsAuraTarget`
                // WaitingFor is already installed by `execute_zone_move`). Stash
                // the unprocessed members so `drain_pending_change_zone_iteration`
                // resumes the mass move after the host is chosen — without the
                // stash, every member after the Aura was silently dropped, so a
                // "return all … from your graveyard" with an Aura among the cards
                // returned only the cards before it (issue #2858: Archangel
                // Elspeth's −6 "returned only one"). Mirrors the targeted
                // multi-object loop above; no `park_waiting_for` (the Aura prompt
                // is the pending WaitingFor) and the Devour snapshot is NOT
                // cleared — the mass-entry event is no longer terminal here and
                // the resumed members may still consume it.
                crate::game::triggers::append_and_collect_logical_zone_trigger_segment(
                    state,
                    &mut logical_zone_change_group,
                    &events[logical_group_event_start..],
                )
                .expect("paused ChangeZoneAll retains its explicit delivery prefix");
                *parked_group = Some(logical_zone_change_group.logical_group_id);
                state.push_change_zone_iteration(
                    crate::types::game_state::PendingChangeZoneIteration {
                        // CR 701.20d + CR 616.1: the whole-library reorder this
                        // instruction performs settles when the resumed tail
                        // completes.
                        library_reorder: library_reorder.take(),
                        pending_return_result_producer: None,
                        logical_zone_change_group,
                        paused_current: anticipated_pause.map(|mut boundary| {
                            boundary.append_delivery_events(&events[delivery_start..]);
                            boundary.mark_counted();
                            boundary
                        }),
                        // CR 122.1h: resumed members of a paused mass return still
                        // receive their counters (Shilgengar's finality counter).
                        // Per-member entry gates have already been resolved into concrete records,
                        // so pause/resume carries each member's full entry plan.
                        remaining: member_entries[i + 1..].to_vec(),
                        source_id: ability.source_id,
                        controller: ability.controller,
                        performed_by: performer,
                        origin: None,
                        destination: dest_zone,
                        enter_transformed: false,
                        enters_under_player,
                        duration: ability.duration.clone(),
                        track_exiled_by_source,
                        face_down_in_exile: ability.context.face_down_in_exile,
                        moved_count: Some(moved_count + 1),
                        // CR 708.2a + CR 708.3: preserve the face-down profile so
                        // resumed members of a paused face-down mass return enter
                        // face down.
                        face_down_profile: face_down_profile.clone(),
                        with_entry_effect: with_entry_effect.clone(),
                        host_restriction: host_restriction.clone(),
                        library_placement: member_library_placement.clone(),
                        library_shuffle,
                        enter_attached_to: None,
                        effect_kind: EffectKind::from(&ability.effect),
                    },
                );
                return Ok(());
            }
        }
    }
    if let Some(library_reorder) = library_reorder {
        let _ = library_reorder.finish(state);
    }
    // CR 614.13a: the whole co-entry event completed without pausing — clear the
    // pre-entry Devour snapshot (its lifetime = this one ChangeZone-to-battlefield
    // event). NOT cleared on the NeedsChoice pause above (the paused devourer's
    // sacrifice + remaining co-entering members still need it).
    if state
        .active_change_zone_frame()
        .is_some_and(|frame| frame.pending.is_none() && frame.awaiting_batch.is_none())
    {
        let _ = state
            .take_active_change_zone_frame()
            .expect("completed ChangeZone owns the active frame");
    }

    // CR 608.2c: "that many" in a later instruction refers back to the prior
    // action's count. Record the number of objects moved so downstream
    // sub-abilities using QuantityRef::EventContextAmount resolve correctly —
    // e.g., Whirlpool Drake: "shuffle the cards from your hand into your library,
    // then draw that many cards."
    state.last_effect_count = Some(moved_count);

    // CR 603.10 + CR 611.2e + CR 608.2c: when a later "is/has" instruction of this resolution may
    // still apply with this entry and no later instruction acts on a moved object after the entry,
    // its triggers are checked once that effect exists; otherwise the owner checks them now.
    // CR 603.2c: the hand-off covers the whole group, so a member that ends outside the
    // battlefield keeps every occurrence with the owner.
    let collector = crate::game::effects::entry_occurrence_collector(state, Some(ability))
        .for_group(
            &logical_zone_change_group,
            &events[logical_group_event_start..],
        );
    crate::game::triggers::complete_logical_zone_trigger_collection_for(
        state,
        &mut logical_zone_change_group,
        &mut events[logical_group_event_start..],
        collector,
    )
    .expect("completed ChangeZoneAll owns every terminal member outcome");

    if let Some(arrivals) = arrivals {
        *arrivals =
            crate::types::game_state::selected_battlefield_arrivals(&logical_zone_change_group);
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

fn owner_scoped_nonbattlefield_mass_filter(
    filter: TargetFilter,
    origin_zones: &[Zone],
) -> TargetFilter {
    if origin_zones.contains(&Zone::Battlefield) {
        return filter;
    }

    match filter {
        TargetFilter::Typed(mut typed) => {
            if let Some(controller) = typed.controller.take() {
                typed.properties.push(FilterProp::Owned { controller });
            }
            TargetFilter::Typed(typed)
        }
        TargetFilter::And { filters } => TargetFilter::And {
            filters: filters
                .into_iter()
                .map(|filter| owner_scoped_nonbattlefield_mass_filter(filter, origin_zones))
                .collect(),
        },
        TargetFilter::Or { filters } => TargetFilter::Or {
            filters: filters
                .into_iter()
                .map(|filter| owner_scoped_nonbattlefield_mass_filter(filter, origin_zones))
                .collect(),
        },
        TargetFilter::Not { filter } => TargetFilter::Not {
            filter: Box::new(owner_scoped_nonbattlefield_mass_filter(
                *filter,
                origin_zones,
            )),
        },
        TargetFilter::TrackedSetFiltered {
            id,
            filter,
            caused_by,
        } => TargetFilter::TrackedSetFiltered {
            id,
            filter: Box::new(owner_scoped_nonbattlefield_mass_filter(
                *filter,
                origin_zones,
            )),
            caused_by,
        },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use crate::game::object_reads::Reader;
    fn afterlife_arrival_handoff(priest_present: bool) {
        use crate::game::ability_utils::build_resolved_from_def_with_targets;
        use crate::game::scenario::GameScenario;
        use crate::types::ability::BattlefieldArrival;
        use crate::types::identifiers::ObjectIncarnationRef;

        const AFTERLIFE: &str = "Delve (Each card you exile from your graveyard while casting this spell pays for {1}.)\nFor each player, choose up to one target creature card in that player's graveyard. Put those cards onto the battlefield under your control. They're Zombies in addition to their other types.";
        const PRIEST: &str =
            "Flash\nIf a nontoken creature would enter and it wasn't cast, exile it instead.";

        let mut scenario = GameScenario::new();
        let caster = PlayerId(0);
        let other = PlayerId(1);
        let source = scenario
            .add_spell_to_hand_from_oracle(caster, "Afterlife from the Loam", false, AFTERLIFE)
            .id();
        let cards = [
            scenario
                .add_creature_to_graveyard(caster, "Grizzly Bears", 2, 2)
                .id(),
            scenario
                .add_creature_to_graveyard(other, "Walking Corpse", 2, 2)
                .id(),
        ];
        if priest_present {
            scenario.add_creature_from_oracle(other, "Containment Priest", 2, 2, PRIEST);
        }
        let mut runner = scenario.build();
        let state = runner.state_mut();
        let departures = cards.map(|id| state.objects[&id].incarnation);
        let parsed = crate::parser::parse_oracle_text(
            AFTERLIFE,
            "Afterlife from the Loam",
            &["Delve".to_owned()],
            &["Sorcery".to_owned()],
            &[],
        );
        let mover = parsed.abilities[0].sub_ability.as_deref().expect("mover");
        // Supply the two chosen occurrences at the producer boundary.
        let mut ability = build_resolved_from_def_with_targets(
            mover,
            source,
            caster,
            cards.into_iter().map(TargetRef::Object).collect(),
        );
        ability.capture_target_incarnations_recursive(state);
        assert!(super::super::forwards_arrival_population(&ability));
        let mut events = Vec::new();
        let step = super::super::resolve_effect_step(state, &ability, &mut events)
            .expect("resolve the staged two-member move");
        assert_eq!(step.progress, super::super::ResolutionProgress::Complete);
        assert!(step.parked_zone_group.is_none());
        let mut child = *ability.sub_ability.expect("embedded arrival rider");
        super::super::bind_completed_arrival_population(
            &mut child,
            super::super::forwarded_battlefield_arrivals(
                step.battlefield_arrivals.expect("typed producer handoff"),
            ),
        );
        let mut forwarded = child
            .context
            .forwarded_result_context
            .expect("settled result before the rider executes")
            .battlefield_arrivals
            .expect("typed child handoff");
        forwarded.sort_by_key(|arrival| arrival.object.object_id);

        // CR 614.6 + CR 400.7j: diverted moves yield no battlefield incarnation.
        let expected_zone = if priest_present {
            Zone::Exile
        } else {
            Zone::Battlefield
        };
        for (id, departed) in cards.into_iter().zip(departures) {
            assert_eq!(state.objects[&id].zone, expected_zone);
            assert_ne!(state.objects[&id].incarnation, departed);
        }
        let expected = if priest_present {
            Vec::new()
        } else {
            cards
                .into_iter()
                .map(|id| BattlefieldArrival {
                    object: ObjectIncarnationRef::of(id, state.objects[&id].incarnation),
                    controller: caster,
                })
                .collect()
        };
        assert_eq!(forwarded, expected);
    }

    #[test]
    fn afterlife_staged_move_forwards_both_battlefield_incarnations() {
        afterlife_arrival_handoff(false);
    }

    #[test]
    fn afterlife_staged_move_forwards_typed_empty_when_priest_diverts_both() {
        afterlife_arrival_handoff(true);
    }

    // Real cards: no printed card exhibits this shape (All oracle_text for '(return|put) (this
    // card|it) ...onto the battlefield attached to (target|that|it)': Arachnus Spinner, Bitterheart
    // Witch, Curse of Misfortunes, Sovereigns of Lost Alara. None has an announced host that can be
    // unavailable while the ability still resolves). Shape: A forward-result
    // put-onto-the-battlefield whose sub attaches the moved card to 'that creature'; with a Milled
    // trigger event present, an unavailable host announcement (own or parent) yields no host
    // instead of the event object. Nearest printed card: Bitterheart Witch ("Deathtouch / When this
    // creature dies, you may search your library for a Curse card, put it onto the battlefield
    // attached to target player, then shuffle."); Sovereigns of Lost Alara ("Exalted (Whenever a
    // creature you control attacks alone, that creature gets +1/+1 until end of turn.) / Whenever a
    // creature you control attacks alone, you may search your library for an Aura card that could
    // enchant that creature, put it onto the battlefield attached to that creature, then shuffle.")
    // -- Bitterheart Witch: trigger with announced attach host, but its single target fizzles
    // whole. Sovereigns: event-referent host, the unassigned fallback case.
    #[test]
    fn unavailable_attachment_host_does_not_use_an_unrelated_event_referent() {
        let mut state = GameState::new_two_player(42);
        state.current_trigger_event = Some(GameEvent::Milled {
            player_id: PlayerId(0),
            object_id: ObjectId(42),
            to: Zone::Graveyard,
        });
        let mut parent = ResolvedAbility::new(Effect::NoOp, vec![], ObjectId(99), PlayerId(0));
        parent.forward_result = true;
        parent.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::Attach {
                attachment: TargetFilter::SelfRef,
                target: TargetFilter::ParentTarget,
                selection: AttachSelection::Targeted,
            },
            vec![],
            ObjectId(99),
            PlayerId(0),
        )));
        assert_eq!(
            resolve_forward_result_search_attach_host(&state, &parent).bound(),
            Some(AttachTarget::Object(ObjectId(42))),
            "unassigned reference retains event fallback"
        );
        for origin in [
            TargetReadOrigin::OwnAnnouncement,
            TargetReadOrigin::ParentAnnouncement,
        ] {
            for on_child in [false, true] {
                let mut bound = parent.clone();
                let node = if on_child {
                    bound.sub_ability.as_deref_mut().unwrap()
                } else {
                    &mut bound
                };
                node.parent_target_missing_reason =
                    Some(ParentTargetMissingReason::IllegalAnnouncement { origin });
                assert_eq!(
                    resolve_forward_result_search_attach_host(&state, &bound).bound(),
                    None,
                    "unavailable {origin:?}, on child={on_child}"
                );
            }
        }
    }

    /// A `forward_result` return to the battlefield from the graveyard whose
    /// own target is `returned` and whose `Attach { SelfRef }` sub names `host`.
    /// Unfinished Business's second instruction is (`Or[Aura, Equipment]`,
    /// `ParentTarget`); Mantle of the Ancients' trigger is (`Or[Aura,
    /// Equipment]`, enchanted creature).
    fn attached_entry(returned: TargetFilter, host: TargetFilter) -> ResolvedAbility {
        let mut effect: Effect = serde_json::from_str(
            r#"{"type":"ChangeZone","origin":"Graveyard","destination":"Battlefield"}"#,
        )
        .expect("a ChangeZone deserializes");
        let Effect::ChangeZone { target, .. } = &mut effect else {
            unreachable!("deserialized as ChangeZone");
        };
        *target = returned;
        let mut entry = ResolvedAbility::new(effect, vec![], ObjectId(99), PlayerId(0));
        entry.forward_result = true;
        entry.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::Attach {
                attachment: TargetFilter::SelfRef,
                target: host,
                selection: AttachSelection::Targeted,
            },
            vec![],
            ObjectId(99),
            PlayerId(0),
        )));
        entry
    }

    fn aura_or_equipment() -> TargetFilter {
        TargetFilter::Or {
            filters: vec![
                TargetFilter::Typed(TypedFilter::default().subtype("Aura".to_string())),
                TargetFilter::Typed(TypedFilter::default().subtype("Equipment".to_string())),
            ],
        }
    }

    fn enchanted_creature() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::EnchantedBy]))
    }

    /// CR 303.4b + CR 608.2c: the classification selects exactly the two
    /// shapes whose own words name the host, and nothing else.
    #[test]
    fn entry_host_source_classifies_only_the_named_host_shapes() {
        assert_eq!(
            entry_host_source(&attached_entry(
                aura_or_equipment(),
                TargetFilter::ParentTarget
            )),
            Some(EntryHostSource::PriorInstructionResult)
        );
        assert_eq!(
            entry_host_source(&attached_entry(aura_or_equipment(), enchanted_creature())),
            Some(EntryHostSource::SourceAttachment)
        );

        // A search put-step: its `Any` target is the found card.
        let search_put = attached_entry(TargetFilter::Any, TargetFilter::ParentTarget);
        // An "if you do" / optional Attach.
        let mut optional = attached_entry(aura_or_equipment(), TargetFilter::ParentTarget);
        optional.sub_ability.as_deref_mut().unwrap().optional = true;
        // A conditional Attach.
        let mut conditional = attached_entry(aura_or_equipment(), TargetFilter::ParentTarget);
        conditional.sub_ability.as_deref_mut().unwrap().condition =
            Some(AbilityCondition::ZoneChangedThisWay {
                filter: TargetFilter::Any,
                destination: Some(Zone::Battlefield),
                arrival_controller: None,
            });
        // A head whose targets are chosen while it resolves (no stack declaration).
        let mut resolution_timed = attached_entry(aura_or_equipment(), TargetFilter::ParentTarget);
        resolution_timed.target_choice_timing = TargetChoiceTiming::Resolution;
        // "Return this card ... attached to that creature": no declared target.
        let self_ref = attached_entry(TargetFilter::SelfRef, TargetFilter::ParentTarget);
        // A plain described creature host.
        let typed_host = attached_entry(
            aura_or_equipment(),
            TargetFilter::Typed(TypedFilter::creature()),
        );
        // Not a forwarded result.
        let mut unforwarded = attached_entry(aura_or_equipment(), TargetFilter::ParentTarget);
        unforwarded.forward_result = false;
        for (label, ability) in [
            ("search put-step", &search_put),
            ("optional attach", &optional),
            ("conditional attach", &conditional),
            ("resolution-timed head", &resolution_timed),
            ("self-ref head", &self_ref),
            ("typed host", &typed_host),
            ("no forward result", &unforwarded),
        ] {
            assert_eq!(entry_host_source(ability), None, "{label}");
        }
    }

    /// CR 608.2c: for the two named-host shapes, the instruction's own rule
    /// beats a host installed by an enclosing drain, through every caller;
    /// a legacy shape still takes the installed host, and a named host that
    /// binds nothing is undefined (CR 303.4i).
    #[test]
    fn named_entry_host_beats_an_installed_continuation_host() {
        use crate::types::proposed_event::TokenHostRequest;
        let mut state = GameState::new_two_player(42);
        let installed = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Installed".to_string(),
            Zone::Battlefield,
        );
        let returned = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Returned creature".to_string(),
            Zone::Battlefield,
        );
        let enchanted = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Enchanted creature".to_string(),
            Zone::Battlefield,
        );
        let source = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Source Aura".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&source).unwrap().attached_to = Some(AttachTarget::Object(enchanted));
        state.resolving_continuation_attach_host = Some(AttachTarget::Object(installed));

        let mut that_creature = attached_entry(aura_or_equipment(), TargetFilter::ParentTarget);
        that_creature.source_id = source;
        let unbound = that_creature.clone();
        that_creature.context.forwarded_result_context = Some(Box::new(
            crate::types::ability::ForwardedResultContext::from_object_ids(&state, &[returned]),
        ));
        let mut enchanted_host = attached_entry(aura_or_equipment(), enchanted_creature());
        enchanted_host.source_id = source;
        let mut legacy = attached_entry(
            aura_or_equipment(),
            TargetFilter::Typed(TypedFilter::creature()),
        );
        legacy.source_id = source;

        for (label, ability, expected) in [
            ("that creature", &that_creature, returned),
            ("enchanted creature", &enchanted_host, enchanted),
        ] {
            assert_eq!(
                forward_result_entry_host_request(&state, ability),
                TokenHostRequest::Bound(AttachTarget::Object(expected)),
                "{label}"
            );
            assert_eq!(
                forward_result_search_attach_host(&state, ability),
                Some(AttachTarget::Object(expected)),
                "{label}"
            );
            assert_eq!(
                resolve_search_continuation_attach_host(&state, ability),
                Some(AttachTarget::Object(expected)),
                "{label}"
            );
        }
        assert_eq!(
            forward_result_entry_host_request(&state, &legacy),
            TokenHostRequest::Bound(AttachTarget::Object(installed)),
            "reach: a legacy shape keeps the installed host"
        );
        assert_eq!(
            forward_result_entry_host_request(&state, &unbound),
            TokenHostRequest::Unbound,
            "a named host with nothing to bind is undefined"
        );
    }

    use super::*;
    use crate::game::engine::apply_as_current;
    use crate::game::zones::create_object;
    use crate::types::ability::EffectResolutionResult;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, AttachSelection, ControllerRef, FilterProp,
        LibraryInstructionActor, MultiTargetSpec, ParentTargetMissingReason, PlayerFilter, PtValue,
        QuantityExpr, QuantityRef, ReplacementDefinition, ReplacementMode, StaticDefinition,
        TargetChoiceTiming, TargetFilter, TargetReadOrigin, TargetRef, ThisWayCause, TypeFilter,
        TypedFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::card::PrintedLoyalty;
    use crate::types::card_type::CoreType;
    use crate::types::counter::CounterType;
    use crate::types::game_state::{
        BatchCompletion, ChangeZoneBatchTail, ChangeZoneCountPolicy, ChangeZoneSettled,
        PendingContinuation, StagedBatchMemberState,
    };
    use crate::types::game_state::{ExileLinkKind, StackEntry, StackEntryKind, ZoneChangeRecord};
    use crate::types::identifiers::{CardId, ObjectId, TrackedSetId};
    use crate::types::keywords::Keyword;
    use crate::types::player::PlayerId;
    use crate::types::replacements::ReplacementEvent;
    use crate::types::resolution::AbilityContinuationFrame;
    use crate::types::statics::{ProhibitionScope, StaticMode};
    use std::sync::Arc;

    fn make_hand_choice_ability(up_to: bool) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Hand),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
    }

    fn exact_scoped_graveyard_exile_ability() -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Exile,
                target: TargetFilter::Typed(TypedFilter::card().properties(vec![
                    FilterProp::Owned {
                        controller: ControllerRef::ScopedPlayer,
                    },
                    FilterProp::InZone {
                        zone: Zone::Graveyard,
                    },
                ])),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.optional = true;
        ability.optional_for = Some(OpponentMayScope::AnyPlayer);
        ability.multi_target = Some(MultiTargetSpec::exact(QuantityExpr::Fixed { value: 3 }));
        ability.target_choice_timing = TargetChoiceTiming::Resolution;
        ability.set_scoped_player_recursive(PlayerId(1));
        ability
    }

    #[test]
    fn exact_scoped_graveyard_exile_feasibility_uses_legal_candidate_count() {
        let mut state = GameState::new_two_player(42);
        let ability = exact_scoped_graveyard_exile_ability();
        for index in 0..2 {
            create_object(
                &mut state,
                CardId(index + 1),
                PlayerId(1),
                format!("Eligible {index}"),
                Zone::Graveyard,
            );
        }
        create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Controller decoy".to_string(),
            Zone::Graveyard,
        );
        assert_eq!(
            exact_scoped_graveyard_exile_is_infeasible(&state, &ability),
            Some(true)
        );

        create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Eligible 2".to_string(),
            Zone::Graveyard,
        );
        assert_eq!(
            exact_scoped_graveyard_exile_is_infeasible(&state, &ability),
            Some(false)
        );
    }

    /// A mandatory resolution-time counted exile from `origin`, shaped like the
    /// printed class ("exile two cards from their hand/graveyard"): the owner
    /// chooses from the named zone, `ScopedPlayer` bound to its controller.
    fn counted_zone_exile_ability(origin: Zone, optional: bool) -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(origin),
                destination: Zone::Exile,
                target: TargetFilter::Typed(TypedFilter::card().properties(vec![
                    FilterProp::Owned {
                        controller: ControllerRef::ScopedPlayer,
                    },
                    FilterProp::InZone { zone: origin },
                ])),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.optional = optional;
        ability.multi_target = Some(MultiTargetSpec::exact(QuantityExpr::Fixed { value: 3 }));
        ability.target_choice_timing = TargetChoiceTiming::Resolution;
        ability.set_scoped_player_recursive(PlayerId(0));
        ability
    }

    fn hand_cards(state: &mut GameState, count: usize) -> Vec<ObjectId> {
        (0..count)
            .map(|index| {
                create_object(
                    state,
                    CardId(index as u64 + 1),
                    PlayerId(0),
                    format!("Hand Card {index}"),
                    Zone::Hand,
                )
            })
            .collect()
    }

    /// CR 609.3 + CR 402.3: a mandatory hand pick takes what exists. Three or
    /// two eligible cards ask for exactly that many; one eligible card takes
    /// the prompt-free lone pick. Reverted, the exact-3 spec
    /// errors at every population below three and nothing is exiled.
    #[test]
    fn counted_mandatory_hand_exile_takes_what_exists() {
        for (eligible, expected) in [(3, 3), (2, 2)] {
            let mut state = GameState::new_two_player(42);
            let cards = hand_cards(&mut state, eligible);
            let ability = counted_zone_exile_ability(Zone::Hand, false);
            resolve(&mut state, &ability, &mut Vec::new()).unwrap();
            let WaitingFor::EffectZoneChoice {
                player,
                cards: offered,
                count,
                min_count,
                up_to,
                zone,
                ..
            } = &state.waiting_for
            else {
                panic!(
                    "{eligible} eligible cards must open a hand pick, got {:?}",
                    state.waiting_for
                );
            };
            assert_eq!(
                (*player, *count, *min_count, *up_to, *zone),
                (PlayerId(0), expected, expected, false, Zone::Hand),
                "{eligible} eligible cards"
            );
            let mut offered_now = offered.to_vec();
            let mut expected_cards = cards.clone();
            offered_now.sort();
            expected_cards.sort();
            assert_eq!(offered_now, expected_cards, "the hand is the whole offer");
        }

        let mut state = GameState::new_two_player(42);
        let only = hand_cards(&mut state, 1)[0];
        let ability = counted_zone_exile_ability(Zone::Hand, false);
        resolve(&mut state, &ability, &mut Vec::new()).unwrap();
        assert!(
            !matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }),
            "one eligible card takes the lone pick, got {:?}",
            state.waiting_for
        );
        assert_eq!(state.objects[&only].zone, Zone::Exile);
        assert!(!state.cost_payment_failed_flag);
    }

    /// CR 609.3 + CR 402.3: the clamp predicate is scoped to the mandatory,
    /// rider-free hand-origin exile. A graveyard origin and the optional and
    /// outcome-reading rider shapes are outside this change's scope, so each
    /// row asserts only that [`hand_pick_takes_what_exists`] is false for it,
    /// not what those shapes should do.
    #[test]
    fn hand_pick_clamp_predicate_declines_graveyard_optional_and_rider_shapes() {
        assert!(
            hand_pick_takes_what_exists(&counted_zone_exile_ability(Zone::Hand, false)),
            "the mandatory hand pick is the clamp's subject"
        );
        assert!(
            !hand_pick_takes_what_exists(&counted_zone_exile_ability(Zone::Graveyard, false)),
            "a graveyard origin is outside the hand class"
        );
        assert!(
            !hand_pick_takes_what_exists(&counted_zone_exile_ability(Zone::Hand, true)),
            "an optional hand pick keeps its own offer gate"
        );

        // Hand with an "if you can't" rider: the rider reads the outcome.
        let mut ridered = counted_zone_exile_ability(Zone::Hand, false);
        let mut rider = ResolvedAbility::new(Effect::NoOp, vec![], ObjectId(100), PlayerId(0));
        rider.condition = Some(AbilityCondition::Not {
            condition: Box::new(AbilityCondition::ZoneChangedThisWay {
                filter: TargetFilter::Any,
                destination: Some(Zone::Exile),
                arrival_controller: None,
            }),
        });
        ridered.sub_ability = Some(Box::new(rider));
        assert!(
            !hand_pick_takes_what_exists(&ridered),
            "a rider that reads the pick's outcome keeps its own gate"
        );
    }

    #[test]
    fn exact_scoped_graveyard_exile_feasibility_declines_adjacent_shapes() {
        let state = GameState::new_two_player(42);
        let baseline = exact_scoped_graveyard_exile_ability();

        let mut ordinary_you_may = baseline.clone();
        ordinary_you_may.optional_for = None;
        assert_eq!(
            exact_scoped_graveyard_exile_is_infeasible(&state, &ordinary_you_may),
            None
        );

        let mut up_to = baseline.clone();
        up_to.multi_target = Some(MultiTargetSpec::up_to(QuantityExpr::Fixed { value: 3 }));
        assert_eq!(
            exact_scoped_graveyard_exile_is_infeasible(&state, &up_to),
            None
        );

        let mut unlimited = baseline.clone();
        unlimited.multi_target = Some(MultiTargetSpec::unlimited(0));
        assert_eq!(
            exact_scoped_graveyard_exile_is_infeasible(&state, &unlimited),
            None
        );

        let mut stack_choice = baseline.clone();
        stack_choice.target_choice_timing = TargetChoiceTiming::Stack;
        assert_eq!(
            exact_scoped_graveyard_exile_is_infeasible(&state, &stack_choice),
            None
        );

        let mut restricted_card_type = baseline.clone();
        if let Effect::ChangeZone {
            target: TargetFilter::Typed(target),
            ..
        } = &mut restricted_card_type.effect
        {
            target.type_filters = vec![TypeFilter::Creature, TypeFilter::Card];
        }
        assert_eq!(
            exact_scoped_graveyard_exile_is_infeasible(&state, &restricted_card_type),
            Some(true)
        );

        let mut object_type_without_card = baseline.clone();
        if let Effect::ChangeZone {
            target: TargetFilter::Typed(target),
            ..
        } = &mut object_type_without_card.effect
        {
            target.type_filters = vec![TypeFilter::Creature];
        }
        assert_eq!(
            exact_scoped_graveyard_exile_is_infeasible(&state, &object_type_without_card),
            None
        );

        let mut controller_relative = baseline.clone();
        if let Effect::ChangeZone { target, .. } = &mut controller_relative.effect {
            *target = TargetFilter::Typed(
                TypedFilter::card()
                    .controller(ControllerRef::You)
                    .properties(vec![FilterProp::InZone {
                        zone: Zone::Graveyard,
                    }]),
            );
        }
        assert_eq!(
            exact_scoped_graveyard_exile_is_infeasible(&state, &controller_relative),
            None
        );

        let mut extra_property = baseline.clone();
        if let Effect::ChangeZone {
            target: TargetFilter::Typed(target),
            ..
        } = &mut extra_property.effect
        {
            target.properties.push(FilterProp::Another);
        }
        assert_eq!(
            exact_scoped_graveyard_exile_is_infeasible(&state, &extra_property),
            None
        );

        let mut wrong_origin = baseline.clone();
        if let Effect::ChangeZone { origin, .. } = &mut wrong_origin.effect {
            *origin = Some(Zone::Hand);
        }
        assert_eq!(
            exact_scoped_graveyard_exile_is_infeasible(&state, &wrong_origin),
            None
        );

        let mut wrong_destination = baseline;
        if let Effect::ChangeZone { destination, .. } = &mut wrong_destination.effect {
            *destination = Zone::Hand;
        }
        assert_eq!(
            exact_scoped_graveyard_exile_is_infeasible(&state, &wrong_destination),
            None
        );
    }

    /// V15 — CR 701.17c + CR 400.7 + CR 603.7c: `resolve` fills an absent
    /// `origin` for a `TriggeringSource` subject from the trigger event's
    /// destination zone — for a mill, "the zone it moved to from the library".
    /// The match ends in `_ => None`, so the compiler never asks for this arm;
    /// without it `origin` stays `None` and the stale-object guard never fires.
    #[test]
    fn triggering_source_origin_fallback_reads_the_milled_destination() {
        let build = |resident: Zone| {
            let mut state = GameState::new_two_player(42);
            let card = create_object(
                &mut state,
                CardId(1),
                PlayerId(1),
                "Milled Card".to_string(),
                resident,
            );
            state.current_trigger_event = Some(GameEvent::Milled {
                player_id: PlayerId(1),
                object_id: card,
                to: Zone::Exile,
            });
            let ability = ResolvedAbility::new(
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: Zone::Hand,
                    target: TargetFilter::TriggeringSource,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            );
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).expect("change zone resolves");
            state.objects[&card].zone
        };

        // Reach guard: the milled card really is in the zone the event names, so
        // the "…, then return it to its owner's hand" clause moves it.
        assert_eq!(build(Zone::Exile), Zone::Hand);

        // Revert-failing leg: the card has since left that zone, so the CR 400.7
        // guard must refuse the move. With the arm removed `origin` is `None`,
        // the guard is skipped, and this card is bounced out of the graveyard.
        assert_eq!(build(Zone::Graveyard), Zone::Graveyard);
    }

    /// An optional `ChangeZone` from source `ObjectId(100)` controlled by P0,
    /// putting `target` onto the battlefield under P0's control.
    fn optional_referent_move(target: TargetFilter, origin: Option<Zone>) -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin,
                destination: Zone::Battlefield,
                target,
                owner_library: false,
                enter_transformed: false,
                enters_under: Some(ControllerRef::You),
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.optional = true;
        ability
    }

    /// P1's card that died (battlefield → graveyard), recorded as the current
    /// trigger event — the "that card" of The Reaper, King No More.
    fn died_card_event(state: &mut GameState) -> ObjectId {
        let card = create_object(
            state,
            CardId(1),
            PlayerId(1),
            "Died Card".to_string(),
            Zone::Graveyard,
        );
        state.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: card,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(ZoneChangeRecord::test_minimal(
                card,
                Some(Zone::Battlefield),
                Zone::Graveyard,
            )),
        });
        card
    }

    /// U1-a/b/c — CR 608.2d + CR 400.7 + CR 111.7: a `TriggeringSource` move is
    /// offerable while the event's card is still in the zone the event put it
    /// in, and impossible once it left that zone or ceased to exist.
    #[test]
    fn optional_triggering_source_move_feasibility_follows_the_event_zone() {
        let ability = optional_referent_move(TargetFilter::TriggeringSource, None);

        let mut state = GameState::new_two_player(42);
        died_card_event(&mut state);
        assert!(
            !optional_triggering_source_move_is_infeasible(&state, &ability, None),
            "the card is still in the graveyard the event put it in"
        );

        let mut state = GameState::new_two_player(42);
        let card = died_card_event(&mut state);
        zones::move_to_zone(&mut state, card, Zone::Exile, &mut Vec::new());
        assert!(
            optional_triggering_source_move_is_infeasible(&state, &ability, None),
            "a card exiled from the graveyard is a new object (CR 400.7)"
        );

        let mut state = GameState::new_two_player(42);
        let card = died_card_event(&mut state);
        state.players[1].graveyard.retain(|id| *id != card);
        state.objects.remove(&card);
        assert!(
            optional_triggering_source_move_is_infeasible(&state, &ability, None),
            "an object that ceased to exist cannot move (CR 111.7)"
        );
    }

    /// U1-d — CR 608.2d + CR 400.7: an explicit origin governs a
    /// `TriggeringSource` move even when the trigger event is not a zone change
    /// (the Tergrid shape: "put that card onto the battlefield" from a
    /// graveyard after a discard).
    #[test]
    fn optional_triggering_source_move_reads_an_explicit_origin() {
        let ability = optional_referent_move(TargetFilter::TriggeringSource, Some(Zone::Graveyard));
        let build = |resident: Zone| {
            let mut state = GameState::new_two_player(42);
            let card = create_object(
                &mut state,
                CardId(1),
                PlayerId(1),
                "Discarded Card".to_string(),
                resident,
            );
            state.current_trigger_event = Some(GameEvent::Discarded {
                player_id: PlayerId(1),
                object_id: card,
                source_id: None,
            });
            state
        };
        assert!(
            !optional_triggering_source_move_is_infeasible(
                &build(Zone::Graveyard),
                &ability,
                Some(Zone::Graveyard)
            ),
            "reach: the discarded card is in the graveyard the effect names"
        );
        assert!(
            optional_triggering_source_move_is_infeasible(
                &build(Zone::Exile),
                &ability,
                Some(Zone::Graveyard)
            ),
            "a card that left the named origin can't be moved from it"
        );
    }

    /// U1-e — CR 608.2d + CR 400.7: "you may return this card from your
    /// graveyard" is offerable for the exact source and impossible once the
    /// source is a new object (stale incarnation).
    #[test]
    fn optional_self_move_feasibility_follows_the_source_incarnation() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Graveyard Source".to_string(),
            Zone::Graveyard,
        );
        let mut ability = optional_referent_move(TargetFilter::SelfRef, Some(Zone::Graveyard));
        ability.source_id = source;
        let incarnation = state.objects[&source].incarnation;

        ability.source_incarnation = Some(incarnation);
        assert!(
            !optional_self_move_is_infeasible(&state, &ability, Some(Zone::Graveyard)),
            "the exact source in its graveyard can be returned"
        );

        ability.source_incarnation = Some(incarnation + 1);
        assert!(
            optional_self_move_is_infeasible(&state, &ability, Some(Zone::Graveyard)),
            "a stale incarnation names no object, so there is nothing to return"
        );
    }

    /// U1-f — CR 400.7 + CR 603.7c: the per-member move leaves a member that is
    /// no longer in the expected origin where it is.
    #[test]
    fn zone_move_member_outside_its_origin_remains() {
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Exiled Card".to_string(),
            Zone::Exile,
        );
        let ctx = ChangeZoneIterationCtx {
            source_id: ObjectId(100),
            controller: PlayerId(0),
            performed_by: PlayerId(0),
            origin: Some(Zone::Graveyard),
            destination: Zone::Battlefield,
            enter_transformed: false,
            enters_under_player: Some(PlayerId(0)),
            duration: None,
            track_exiled_by_source: false,
            face_down_in_exile: Default::default(),
            face_down_profile: None,
            with_entry_effect: None,
            host_restriction: None,
            library_placement: None,
            library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
            enter_attached_to: None,
        };
        let member = ChangeZoneMemberEntry {
            object_id: card,
            enter_with_counters: vec![],
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
        };
        let group = state.allocate_logical_zone_change_group(&ZoneChangeAnnouncement::all(
            &[card],
            Zone::Battlefield,
        ));
        let result = process_one_zone_move_with_terminal(
            &mut state,
            &mut crate::game::zone_pipeline::SimultaneousEntrants::of(&group),
            &ctx,
            &member,
            None,
            ExitLayersFlush::BeforeExit,
            group.announced_members(),
            &mut Vec::new(),
        );
        assert!(matches!(
            result,
            crate::game::zone_pipeline::ZoneMoveTerminalResult::Completed(
                crate::types::game_state::ZoneMoveCompletion::Remained
            )
        ));
        assert_eq!(state.objects[&card].zone, Zone::Exile);
    }

    #[test]
    fn move_from_hand_to_battlefield() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card".to_string(),
            Zone::Hand,
        );
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Hand),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.battlefield.contains(&obj_id));
        assert!(!state.players[0].hand.contains(&obj_id));
    }

    /// CR 110.2a + CR 109.4: "put ... onto the battlefield under target player's
    /// control" enters the card under the chosen player, not the ability
    /// controller. Before, any `enters_under` other than `You` errored at the
    /// resolver; now it routes through the canonical `ControllerRef` resolver.
    #[test]
    fn enters_under_target_player_puts_card_under_chosen_player() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card".to_string(),
            Zone::Hand,
        );
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Hand),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: Some(ControllerRef::TargetPlayer),
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(obj_id), TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.battlefield.contains(&obj_id));
        assert_eq!(
            state.objects[&obj_id].controller,
            PlayerId(1),
            "card must enter under target player's control (CR 110.2a), not the ability controller"
        );
    }

    /// CR 110.2a + CR 115.10: "each player puts ... onto the battlefield under
    /// their control" — under `player_scope` the entering card's controller is
    /// the scoped (iterating) player, resolved via `ControllerRef::ScopedPlayer`.
    #[test]
    fn enters_under_scoped_player_uses_iterating_player() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Card".to_string(),
            Zone::Hand,
        );
        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Hand),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: Some(ControllerRef::ScopedPlayer),
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        ability.set_scoped_player_recursive(PlayerId(1));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.battlefield.contains(&obj_id));
        assert_eq!(
            state.objects[&obj_id].controller,
            PlayerId(1),
            "card must enter under the scoped (iterating) player's control"
        );
    }

    /// CR 614.1c + CR 122.1: A creature entering under a controller who has an
    /// active "Other creatures you control enter with an additional +1/+1 counter
    /// on them" static (Kalain-class) enters the battlefield with that extra
    /// +1/+1 counter folded into its entry.
    #[test]
    fn enters_with_additional_counter_from_active_static() {
        let mut state = GameState::new_two_player(42);

        // Static source (Kalain) on the battlefield, controlled by player 0.
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Kalain, Reclusive Painter".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
        }
        let def = StaticDefinition::new(StaticMode::EntersWithAdditionalCounters {
            counter_type: CounterType::Plus1Plus1,
            count: 1,
        })
        .affected(TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::You)
                .properties(vec![FilterProp::Another]),
        ));
        {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.static_definitions.push(def.clone());
            Arc::make_mut(&mut obj.base_static_definitions).push(def);
        }

        // A creature you control entering from hand.
        let entering = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&entering)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Hand),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(entering)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.battlefield.contains(&entering));
        assert_eq!(
            state.objects[&entering]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(1),
            "entering creature must have one +1/+1 counter from the active static, got {:?}",
            state.objects[&entering].counters(Reader::Outside)
        );

        // CR 613.7: the static's own source ("Other") must not have received a
        // counter from its own static.
        assert_eq!(
            state.objects[&source]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            None,
            "the Other-scoped static must not grant the source itself a counter"
        );
    }

    /// CR 122.1 + CR 614.1c + CR 608.2c: `Effect::ChangeZone.conditional_enter_with_counters`
    /// gates entry-time counters on the moved object's type ("if you put an artifact
    /// onto the battlefield this way, put two +1/+1 counters on it" — Oviya). The
    /// artifact matches the `Typed(Artifact)` filter and enters with 2 counters; a
    /// non-artifact creature put the SAME way matches nothing and enters with 0.
    /// Drives the real `resolve()` seam (change_zone.rs single-object move →
    /// `enter_with_counters_for_object`). REVERT: removing the filter gate makes the
    /// non-artifact arm receive 2 counters, flipping the negative assertion.
    #[test]
    fn conditional_enter_with_counters_gates_on_moved_object_type() {
        fn put_with_artifact_gate(core: CoreType) -> u32 {
            let mut state = GameState::new_two_player(42);
            let entering = create_object(
                &mut state,
                CardId(2),
                PlayerId(0),
                "Card".to_string(),
                Zone::Hand,
            );
            state
                .objects
                .get_mut(&entering)
                .unwrap()
                .card_types
                .core_types
                .push(core);
            let ability = ResolvedAbility::new(
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: Some(Zone::Hand),
                    destination: Zone::Battlefield,
                    target: TargetFilter::Any,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![(
                        TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact)),
                        CounterType::Plus1Plus1,
                        QuantityExpr::Fixed { value: 2 },
                    )],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
                vec![TargetRef::Object(entering)],
                ObjectId(100),
                PlayerId(0),
            );
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).unwrap();
            assert!(state.battlefield.contains(&entering));
            state.objects[&entering]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0)
        }

        assert_eq!(
            put_with_artifact_gate(CoreType::Artifact),
            2,
            "artifact put this way enters with two +1/+1 counters"
        );
        assert_eq!(
            put_with_artifact_gate(CoreType::Creature),
            0,
            "non-artifact creature put the same way enters with zero counters (REVERT flips this)"
        );
    }

    /// CR 614.1c: A permanent's "enters with" replacement static only applies
    /// if it was already functioning before the permanent entered. A creature
    /// entering from hand must not see its own newly-functioning static after
    /// `move_to_zone` and grant itself a counter retroactively.
    #[test]
    fn entering_creature_does_not_apply_its_own_enter_static() {
        let mut state = GameState::new_two_player(42);
        let entering = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Self Static Creature".to_string(),
            Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&entering).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            let def = StaticDefinition::new(StaticMode::EntersWithAdditionalCounters {
                counter_type: CounterType::Plus1Plus1,
                count: 1,
            })
            .affected(TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::You),
            ));
            obj.static_definitions.push(def.clone());
            Arc::make_mut(&mut obj.base_static_definitions).push(def);
        }

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Hand),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(entering)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.battlefield.contains(&entering));
        assert_eq!(
            state.objects[&entering]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            None,
            "entering creature must not apply its own newly-functioning static, got {:?}",
            state.objects[&entering].counters(Reader::Outside)
        );
    }

    #[test]
    fn aura_put_onto_battlefield_by_effect_attaches_to_single_legal_host() {
        let mut state = GameState::new_two_player(42);
        let aura_id = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Returned Aura".to_string(),
            Zone::Graveyard,
        );
        {
            let aura = state.objects.get_mut(&aura_id).unwrap();
            aura.card_types.core_types.push(CoreType::Enchantment);
            aura.card_types.subtypes.push("Aura".to_string());
            aura.keywords
                .push(Keyword::Enchant(TargetFilter::Typed(TypedFilter::new(
                    TypeFilter::Creature,
                ))));
        }

        let host_id = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Legal Host".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&host_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::SpecificObject { id: aura_id },
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&aura_id].zone, Zone::Battlefield);
        assert_eq!(
            state.objects[&aura_id]
                .attached_to
                .and_then(|target| target.as_object()),
            Some(host_id)
        );
        assert!(state.objects[&host_id].attachments.contains(&aura_id));
    }

    #[test]
    fn aura_put_onto_battlefield_by_effect_stays_put_without_legal_host() {
        let mut state = GameState::new_two_player(42);
        let aura_id = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Returned Aura".to_string(),
            Zone::Graveyard,
        );
        {
            let aura = state.objects.get_mut(&aura_id).unwrap();
            aura.card_types.core_types.push(CoreType::Enchantment);
            aura.card_types.subtypes.push("Aura".to_string());
            aura.keywords
                .push(Keyword::Enchant(TargetFilter::Typed(TypedFilter::new(
                    TypeFilter::Creature,
                ))));
        }

        let host_id = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Illegal Host".to_string(),
            Zone::Battlefield,
        );
        {
            let host = state.objects.get_mut(&host_id).unwrap();
            host.card_types.core_types.push(CoreType::Creature);
            host.static_definitions.push(
                StaticDefinition::new(StaticMode::Other("CantBeEnchanted".to_string()))
                    .affected(TargetFilter::SelfRef),
            );
        }

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::SpecificObject { id: aura_id },
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&aura_id].zone, Zone::Graveyard);
        assert!(state.objects[&aura_id].attached_to.is_none());
        assert!(!state.objects[&host_id].attachments.contains(&aura_id));
    }

    #[test]
    fn aura_put_onto_battlefield_by_effect_prompts_for_multiple_legal_hosts() {
        let mut state = GameState::new_two_player(42);
        let aura_id = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Returned Aura".to_string(),
            Zone::Graveyard,
        );
        {
            let aura = state.objects.get_mut(&aura_id).unwrap();
            aura.card_types.core_types.push(CoreType::Enchantment);
            aura.card_types.subtypes.push("Aura".to_string());
            aura.keywords
                .push(Keyword::Enchant(TargetFilter::Typed(TypedFilter::new(
                    TypeFilter::Creature,
                ))));
        }

        let first_host = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "First Host".to_string(),
            Zone::Battlefield,
        );
        let second_host = create_object(
            &mut state,
            CardId(12),
            PlayerId(0),
            "Second Host".to_string(),
            Zone::Battlefield,
        );
        for host_id in [first_host, second_host] {
            state
                .objects
                .get_mut(&host_id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::SpecificObject { id: aura_id },
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ReturnAsAuraTarget {
                player,
                returned_id,
                legal_targets,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*returned_id, aura_id);
                assert_eq!(
                    legal_targets,
                    &vec![
                        TargetRef::Object(first_host),
                        TargetRef::Object(second_host)
                    ]
                );
            }
            other => panic!("expected Aura host choice, got {other:?}"),
        }
        assert_eq!(state.objects[&aura_id].zone, Zone::Battlefield);
        assert!(state.objects[&aura_id].attached_to.is_none());

        apply_as_current(
            &mut state,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(second_host)),
            },
        )
        .unwrap();

        assert_eq!(
            state.objects[&aura_id]
                .attached_to
                .and_then(|target| target.as_object()),
            Some(second_host)
        );
        assert!(state.objects[&second_host].attachments.contains(&aura_id));
        assert!(!state.objects[&first_host].attachments.contains(&aura_id));
    }

    #[test]
    fn aura_put_onto_battlefield_by_effect_resumes_multi_target_move_after_choice() {
        let mut state = GameState::new_two_player(42);
        let aura_id = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Returned Aura".to_string(),
            Zone::Graveyard,
        );
        {
            let aura = state.objects.get_mut(&aura_id).unwrap();
            aura.card_types.core_types.push(CoreType::Enchantment);
            aura.card_types.subtypes.push("Aura".to_string());
            aura.keywords
                .push(Keyword::Enchant(TargetFilter::Typed(TypedFilter::new(
                    TypeFilter::Creature,
                ))));
        }

        let other_card = create_object(
            &mut state,
            CardId(13),
            PlayerId(0),
            "Other Permanent".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&other_card)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let first_host = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "First Host".to_string(),
            Zone::Battlefield,
        );
        let second_host = create_object(
            &mut state,
            CardId(12),
            PlayerId(0),
            "Second Host".to_string(),
            Zone::Battlefield,
        );
        for host_id in [first_host, second_host] {
            state
                .objects
                .get_mut(&host_id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(aura_id), TargetRef::Object(other_card)],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReturnAsAuraTarget { .. }
        ));
        // R4c: the remaining members ride the staged batch owner (marker below
        // the BatchDelivery) rather than a legacy `pending` carrier.
        assert!(staged_change_zone(&state).is_some());
        assert_eq!(state.objects[&other_card].zone, Zone::Graveyard);

        let result = apply_as_current(
            &mut state,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(second_host)),
            },
        )
        .unwrap();

        assert_eq!(
            state.objects[&aura_id]
                .attached_to
                .and_then(|target| target.as_object()),
            Some(second_host)
        );
        assert!(state.objects[&second_host].attachments.contains(&aura_id));
        assert_eq!(state.objects[&other_card].zone, Zone::Battlefield);
        assert!(state.active_change_zone_frame().is_none());
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        ));
        let change_zone_resolutions = result
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::ChangeZone,
                        source_id: ObjectId(100),
                        ..
                    }
                )
            })
            .count();
        assert_eq!(change_zone_resolutions, 1);
        // R4c residual R-c13 discriminator: exactly one ChangeZone resolution
        // event — the `ReturnAsAuraTarget` resume handler's premature copy is
        // absorbed — and it sits at the canonical completion position, after
        // the remaining member's delivery (legacy order).
        let resolved_at = result.events.iter().position(|event| {
            matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::ChangeZone,
                    source_id: ObjectId(100),
                    ..
                }
            )
        });
        let last_zone_changed = result
            .events
            .iter()
            .rposition(|event| matches!(event, GameEvent::ZoneChanged { .. }));
        assert!(
            matches!(
                (resolved_at, last_zone_changed),
                (Some(resolved), Some(changed)) if resolved > changed
            ),
            "the single ChangeZone EffectResolved must follow every remaining delivery"
        );
    }

    /// Issue #2858 (Archangel Elspeth −6): "Return all nonland permanent cards …
    /// from your graveyard to the battlefield" must return EVERY qualifying card,
    /// even when an Aura among them surfaces a host-attachment prompt. The mass
    /// `resolve_all` loop must stash the unprocessed members on
    /// `NeedsAuraAttachmentChoice` (mirroring the targeted loop) so the drain
    /// resumes them after the host is chosen — pre-fix it returned early, so
    /// every member after the Aura was silently dropped ("returned only one").
    #[test]
    fn change_zone_all_resumes_remaining_members_after_aura_host_choice() {
        let mut state = GameState::new_two_player(42);

        // An Aura (enchant creature) plus three creature cards in P0's graveyard.
        let aura_id = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Graveyard Aura".to_string(),
            Zone::Graveyard,
        );
        {
            let aura = state.objects.get_mut(&aura_id).unwrap();
            aura.card_types.core_types.push(CoreType::Enchantment);
            aura.card_types.subtypes.push("Aura".to_string());
            aura.keywords
                .push(Keyword::Enchant(TargetFilter::Typed(TypedFilter::new(
                    TypeFilter::Creature,
                ))));
        }
        let mut creature_ids = Vec::new();
        for i in 0..3u64 {
            let id = create_object(
                &mut state,
                CardId(20 + i),
                PlayerId(0),
                format!("Grave Beast {i}"),
                Zone::Graveyard,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
            creature_ids.push(id);
        }

        // Two creatures on the battlefield before the move, so the Aura's host is
        // a choice: CR 303.4f + CR 614.12, the creatures entering with it are
        // never hosts, so only these two are offered.
        let board_creature = |state: &mut GameState, card: u64, name: &str| {
            let id = create_object(
                state,
                CardId(card),
                PlayerId(0),
                name.to_string(),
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
        let host = board_creature(&mut state, 30, "Host");
        let other_host = board_creature(&mut state, 31, "Other Host");

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::None,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();

        // The mass move paused on the Aura's host choice and stashed the
        // unprocessed members for resume (pre-fix this stash never happened).
        let WaitingFor::ReturnAsAuraTarget { legal_targets, .. } = &state.waiting_for else {
            panic!("the Aura's host is a choice, got {:?}", state.waiting_for);
        };
        assert_eq!(
            legal_targets,
            &vec![TargetRef::Object(host), TargetRef::Object(other_host)],
            "only the creatures on the battlefield before the move are hosts"
        );
        assert!(
            staged_change_zone(&state).is_some(),
            "remaining members must be stashed so the mass move can resume"
        );

        // Choosing the host resumes the move — every creature must reach the
        // battlefield, not just the ones before the Aura in iteration order.
        apply_as_current(
            &mut state,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(host)),
            },
        )
        .unwrap();

        assert_eq!(
            state.objects[&aura_id]
                .attached_to
                .and_then(|target| target.as_object()),
            Some(host)
        );
        for id in &creature_ids {
            assert_eq!(
                state.objects[id].zone,
                Zone::Battlefield,
                "every returned creature must reach the battlefield"
            );
        }
        assert!(state.active_change_zone_frame().is_none());
        assert_eq!(
            state.last_effect_count,
            Some(4),
            "paused ChangeZoneAll must preserve the moved-object count for chained 'that many' effects"
        );
    }

    #[test]
    fn aura_put_onto_battlefield_by_effect_prompts_for_multiple_player_hosts() {
        let mut state = GameState::new_two_player(42);
        let aura_id = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Returned Curse".to_string(),
            Zone::Graveyard,
        );
        {
            let aura = state.objects.get_mut(&aura_id).unwrap();
            aura.card_types.core_types.push(CoreType::Enchantment);
            aura.card_types.subtypes.push("Aura".to_string());
            aura.keywords.push(Keyword::Enchant(TargetFilter::Player));
        }

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::SpecificObject { id: aura_id },
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ReturnAsAuraTarget {
                player,
                returned_id,
                legal_targets,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*returned_id, aura_id);
                assert_eq!(
                    legal_targets,
                    &vec![
                        TargetRef::Player(PlayerId(0)),
                        TargetRef::Player(PlayerId(1))
                    ]
                );
            }
            other => panic!("expected Aura host choice, got {other:?}"),
        }

        apply_as_current(
            &mut state,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(PlayerId(1))),
            },
        )
        .unwrap();

        assert_eq!(
            state.objects[&aura_id].attached_to,
            Some(crate::game::game_object::AttachTarget::Player(PlayerId(1)))
        );
    }

    #[test]
    fn change_zone_any_number_from_hand_prompts_for_all_eligible_cards() {
        let mut state = GameState::new_two_player(42);
        let bear = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Hand,
        );
        let wolf = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Wolf".to_string(),
            Zone::Hand,
        );
        let island = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Island".to_string(),
            Zone::Hand,
        );
        for id in [bear, wolf] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Hand),
                destination: Zone::Battlefield,
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![crate::types::ability::TypeFilter::Creature],
                    controller: Some(ControllerRef::You),
                    properties: vec![FilterProp::InZone { zone: Zone::Hand }],
                }),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.multi_target = Some(crate::types::ability::MultiTargetSpec::unlimited(0));
        ability.target_choice_timing = crate::types::ability::TargetChoiceTiming::Resolution;
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                min_count,
                up_to,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 2);
                assert_eq!(*min_count, 0);
                assert!(*up_to);
                assert!(cards.contains(&bear));
                assert!(cards.contains(&wolf));
                assert!(!cards.contains(&island));
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }
    }

    #[test]
    fn change_zone_choice_can_move_cards_from_hand_and_graveyard() {
        let mut state = GameState::new_two_player(42);
        let hand_land = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Hand,
        );
        let graveyard_land = create_object(
            &mut state,
            CardId(12),
            PlayerId(0),
            "Island".to_string(),
            Zone::Graveyard,
        );
        let opposing_land = create_object(
            &mut state,
            CardId(13),
            PlayerId(1),
            "Mountain".to_string(),
            Zone::Graveyard,
        );
        for id in [hand_land, graveyard_land, opposing_land] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Land);
        }

        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Battlefield,
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![crate::types::ability::TypeFilter::Land],
                    controller: Some(ControllerRef::You),
                    properties: vec![FilterProp::InAnyZone {
                        zones: vec![Zone::Hand, Zone::Graveyard],
                    }],
                }),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Tapped,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.multi_target = Some(crate::types::ability::MultiTargetSpec::fixed(0, 2));
        ability.target_choice_timing = crate::types::ability::TargetChoiceTiming::Resolution;
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice { cards, count, .. } => {
                assert_eq!(*count, 2);
                assert!(cards.contains(&hand_land));
                assert!(cards.contains(&graveyard_land));
                assert!(!cards.contains(&opposing_land));
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }
        let WaitingFor::EffectZoneChoice {
            privacy_zones: prompt_scope,
            ..
        } = &state.waiting_for
        else {
            panic!("the mixed choice must be open");
        };
        assert_eq!(
            prompt_scope.as_deref(),
            Some([Zone::Hand, Zone::Graveyard].as_slice()),
            "the producer must carry the mixed scan scope on the prompt"
        );
        let observer = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(1));
        let WaitingFor::EffectZoneChoice {
            cards: observer_cards,
            count: observer_count,
            min_count: observer_min_count,
            up_to: observer_up_to,
            ..
        } = &observer.waiting_for
        else {
            panic!("observer must retain the mixed-scope prompt");
        };
        assert!(
            observer_cards.is_empty(),
            "a mixed private/public scope must not expose ids; got {observer_cards:?}"
        );
        assert_eq!(
            (*observer_count, *observer_min_count, *observer_up_to),
            (0, 0, true),
            "the full observer envelope must be normalized"
        );

        // A rejected answer leaves the prompt (and its scope) pending.
        assert!(
            apply_as_current(
                &mut state,
                GameAction::SelectCards {
                    cards: vec![opposing_land],
                },
            )
            .is_err(),
            "an ineligible pick must be rejected"
        );
        let WaitingFor::EffectZoneChoice { privacy_zones, .. } = &state.waiting_for else {
            panic!("a rejected answer must keep the mixed choice open");
        };
        assert!(
            privacy_zones.is_some(),
            "a rejected answer must preserve the prompt's privacy scope"
        );

        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![hand_land, graveyard_land],
            },
        )
        .expect("one resolution-time choice must be able to select both source zones");

        assert!(
            !matches!(
                &state.waiting_for,
                WaitingFor::EffectZoneChoice {
                    privacy_zones: Some(_),
                    ..
                }
            ),
            "the answered prompt must retire its carried privacy scope"
        );

        for id in [hand_land, graveyard_land] {
            assert_eq!(state.objects[&id].zone, Zone::Battlefield);
            assert!(state.objects[&id].tapped);
        }
        assert_eq!(state.objects[&opposing_land].zone, Zone::Graveyard);

        // CR 402.3: a following public-only producer carries no scope; its
        // chooser and observer envelopes must stay exact rather than inherit
        // the answered prompt's private classification.
        let second_grave = create_object(
            &mut state,
            CardId(14),
            PlayerId(0),
            "Second Graveyard Forest".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&second_grave)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        let mut second = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Hand,
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![crate::types::ability::TypeFilter::Land],
                    controller: Some(ControllerRef::You),
                    properties: vec![FilterProp::InZone {
                        zone: Zone::Graveyard,
                    }],
                }),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(101),
            PlayerId(0),
        );
        second.multi_target = Some(crate::types::ability::MultiTargetSpec::up_to(
            QuantityExpr::Fixed { value: 1 },
        ));
        second.target_choice_timing = crate::types::ability::TargetChoiceTiming::Resolution;
        resolve(&mut state, &second, &mut events).unwrap();

        let WaitingFor::EffectZoneChoice { privacy_zones, .. } = &state.waiting_for else {
            panic!("the following public choice must be open");
        };
        assert!(
            privacy_zones.is_none(),
            "a public-only prompt must not carry a privacy scope"
        );
        let observer = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(1));
        let WaitingFor::EffectZoneChoice {
            cards: observer_cards,
            count: observer_count,
            min_count: observer_min_count,
            up_to: observer_up_to,
            ..
        } = &observer.waiting_for
        else {
            panic!("observer must retain the following public prompt");
        };
        assert_eq!(
            observer_cards,
            &vec![second_grave],
            "public graveyard candidates stay visible to the observer"
        );
        assert_eq!(
            (*observer_count, *observer_min_count, *observer_up_to),
            (1, 0, true)
        );
        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![second_grave],
            },
        )
        .expect("the chooser retains a legal answer for the next prompt");
        assert_eq!(
            state.objects[&second_grave].zone,
            Zone::Hand,
            "the next prompt's accepted answer must still resolve"
        );
    }

    /// CR 608.2c: supplemental authority coverage for Unification's zone
    /// union. Its printed choice is not random; the random sibling exercises
    /// the same immediate-delivery authority without inventing a card fixture.
    #[test]
    fn immediate_zone_union_choices_use_the_selected_objects_origin() {
        for random in [false, true] {
            for origin in [Zone::Hand, Zone::Graveyard] {
                let mut state = GameState::new_two_player(42);
                let chosen = create_object(
                    &mut state,
                    CardId(11),
                    PlayerId(0),
                    "Spacecraft subject".to_string(),
                    origin,
                );
                let mut ability = make_hand_choice_ability(false);
                if let Effect::ChangeZone { origin, target, .. } = &mut ability.effect {
                    *origin = None;
                    *target = TargetFilter::Typed(TypedFilter::card().properties(vec![
                        FilterProp::InAnyZone {
                            zones: vec![Zone::Hand, Zone::Graveyard],
                        },
                    ]));
                }
                ability.target_choice_timing = TargetChoiceTiming::Resolution;
                if random {
                    ability.target_selection_mode = TargetSelectionMode::Random;
                }
                let mut events = Vec::new();
                resolve(&mut state, &ability, &mut events).unwrap();
                assert_eq!(state.objects[&chosen].zone, Zone::Battlefield);
                assert!(events.iter().any(|event| matches!(event,
                    GameEvent::ZoneChanged { object_id, from, to: Zone::Battlefield, .. }
                        if *object_id == chosen && *from == Some(origin)
                )));
            }
        }
    }

    /// CR 608.2c: an explicit one-zone `InAnyZone` filter is still an
    /// authoritative zone constraint. Both the interactive and mass
    /// ChangeZone resolvers must scan that zone instead of defaulting to the
    /// battlefield.
    #[test]
    fn singleton_in_any_zone_is_authoritative_for_change_zone_variants() {
        let mut choice_state = GameState::new_two_player(42);
        let graveyard_card = create_object(
            &mut choice_state,
            CardId(31),
            PlayerId(0),
            "Graveyard Card".to_string(),
            Zone::Graveyard,
        );
        let battlefield_decoy = create_object(
            &mut choice_state,
            CardId(32),
            PlayerId(0),
            "Battlefield Decoy".to_string(),
            Zone::Battlefield,
        );
        let mut choice_ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Hand,
                target: TargetFilter::Typed(TypedFilter::default().properties(vec![
                    FilterProp::InAnyZone {
                        zones: vec![Zone::Graveyard],
                    },
                ])),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        choice_ability.multi_target =
            Some(MultiTargetSpec::up_to(QuantityExpr::Fixed { value: 1 }));
        choice_ability.target_choice_timing = TargetChoiceTiming::Resolution;
        let mut events = Vec::new();
        resolve(&mut choice_state, &choice_ability, &mut events).unwrap();

        match &choice_state.waiting_for {
            WaitingFor::EffectZoneChoice { cards, .. } => {
                assert!(cards.contains(&graveyard_card));
                assert!(!cards.contains(&battlefield_decoy));
            }
            other => panic!("expected graveyard EffectZoneChoice, got {other:?}"),
        }
        let WaitingFor::EffectZoneChoice { privacy_zones, .. } = &choice_state.waiting_for else {
            panic!("the public graveyard choice must be open");
        };
        assert!(
            privacy_zones.is_none(),
            "a public-only graveyard scope must not be carried on the prompt"
        );
        let observer = crate::game::visibility::filter_state_for_viewer(&choice_state, PlayerId(1));
        let WaitingFor::EffectZoneChoice {
            cards: observer_cards,
            ..
        } = &observer.waiting_for
        else {
            panic!("observer must retain the public graveyard prompt");
        };
        assert_eq!(
            observer_cards,
            &vec![graveyard_card],
            "public graveyard candidates stay visible to the observer"
        );

        let mut all_state = GameState::new_two_player(42);
        let all_graveyard_card = create_object(
            &mut all_state,
            CardId(33),
            PlayerId(0),
            "Mass Graveyard Card".to_string(),
            Zone::Graveyard,
        );
        let all_battlefield_decoy = create_object(
            &mut all_state,
            CardId(34),
            PlayerId(0),
            "Mass Battlefield Decoy".to_string(),
            Zone::Battlefield,
        );
        let all_ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: None,
                destination: Zone::Exile,
                target: TargetFilter::Typed(TypedFilter::default().properties(vec![
                    FilterProp::InAnyZone {
                        zones: vec![Zone::Graveyard],
                    },
                ])),
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        resolve_all(&mut all_state, &all_ability, &mut events).unwrap();

        assert_eq!(all_state.objects[&all_graveyard_card].zone, Zone::Exile);
        assert_eq!(
            all_state.objects[&all_battlefield_decoy].zone,
            Zone::Battlefield
        );
    }

    /// CR 614.12: `effective_enter_mods` applies the tapped/attacking riders
    /// only when the moved object matches the gate filter (Summoner's Grimoire's
    /// "if that card is an enchantment card"). Direct, revert-failing unit test:
    /// reverting the gate (applying riders unconditionally) flips the
    /// non-enchantment assertion from `(Unspecified, false)` to `(Tapped, true)`.
    #[test]
    fn effective_enter_mods_gates_riders_on_moved_object_type() {
        let mut state = GameState::new_two_player(42);
        let ench = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Aura Creature".to_string(),
            Zone::Hand,
        );
        let plain = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Hand,
        );
        {
            let o = state.objects.get_mut(&ench).unwrap();
            o.card_types.core_types.push(CoreType::Creature);
            o.card_types.core_types.push(CoreType::Enchantment);
        }
        state
            .objects
            .get_mut(&plain)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let gate = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Enchantment],
            controller: None,
            properties: vec![],
        });
        let src = ObjectId(100);
        let entry = EntryGateContext {
            destination: Zone::Battlefield,
            controller_override: None,
            enter_transformed: false,
        };
        // Enchantment moved object -> base riders apply.
        assert_eq!(
            effective_enter_mods(
                &state,
                ench,
                entry,
                src,
                crate::types::zones::EtbTapState::Tapped,
                true,
                Some(&gate),
            ),
            (crate::types::zones::EtbTapState::Tapped, true),
        );
        // Non-enchantment moved object -> riders suppressed (CR 614.12).
        assert_eq!(
            effective_enter_mods(
                &state,
                plain,
                entry,
                src,
                crate::types::zones::EtbTapState::Tapped,
                true,
                Some(&gate),
            ),
            (crate::types::zones::EtbTapState::Unspecified, false),
        );
        // No gate -> riders apply unconditionally (Stangg / Shark Shredder).
        assert_eq!(
            effective_enter_mods(
                &state,
                plain,
                entry,
                src,
                crate::types::zones::EtbTapState::Tapped,
                true,
                None,
            ),
            (crate::types::zones::EtbTapState::Tapped, true),
        );
    }

    /// CR 614.12 (production-path, revert-failing): drive the real
    /// `EffectZoneChoice` resume route — resolve → pause → `SelectCards` through
    /// `apply_as_current` → `process_one_zone_move`. The `enters_modified_if`
    /// gate must survive the pick pause (carried on `WaitingFor::EffectZoneChoice`
    /// → ctx) and tap only a matching (enchantment) moved object. Reverting the
    /// gate taps the plain creature too, failing the `false` case.
    #[test]
    fn enters_modified_if_gates_tapped_through_choice_resume() {
        for (is_enchantment, expect_tapped) in [(true, true), (false, false)] {
            let mut state = GameState::new_two_player(42);
            // CR 508.4: a creature put onto the battlefield attacking joins
            // `combat.attackers`; that site only mutates combat when one exists,
            // so the controller's combat must be live for the attacking rider to
            // be observable (and for its gated outcome to be measurable).
            state.combat = Some(crate::game::combat::CombatState::default());
            let card = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Card".to_string(),
                Zone::Hand,
            );
            {
                let o = state.objects.get_mut(&card).unwrap();
                o.card_types.core_types.push(CoreType::Creature);
                if is_enchantment {
                    o.card_types.core_types.push(CoreType::Enchantment);
                }
            }
            let gate = TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Enchantment],
                controller: None,
                properties: vec![],
            });
            let mut ability = ResolvedAbility::new(
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: Some(Zone::Hand),
                    destination: Zone::Battlefield,
                    target: TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Creature],
                        controller: Some(ControllerRef::You),
                        properties: vec![FilterProp::InZone { zone: Zone::Hand }],
                    }),
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Tapped,
                    enters_attacking: true,
                    up_to: true,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: Some(gate),
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            );
            ability.multi_target = Some(MultiTargetSpec::unlimited(0));
            ability.target_choice_timing = crate::types::ability::TargetChoiceTiming::Resolution;
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).unwrap();
            assert!(
                matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }),
                "expected interactive EffectZoneChoice pause"
            );
            apply_as_current(&mut state, GameAction::SelectCards { cards: vec![card] }).unwrap();
            assert!(state.battlefield.contains(&card));
            assert_eq!(
                state.objects[&card].tapped, expect_tapped,
                "enchantment={is_enchantment}: tapped rider must be gated on the moved object's type (CR 614.12)"
            );
            // CR 508.4 + CR 614.12: the `enters_attacking` rider is fed by the
            // same `effective_enter_mods` tuple as `enter_tapped`, so the gate
            // must suppress the attacking-application site too. "Enters tapped
            // and attacking" couples both flags, hence `expect_attacking ==
            // expect_tapped`: attacking for the enchantment, not for the plain
            // creature. Observe via the authoritative combat-attacker set (the
            // same accessor `enters_attacking_adds_to_combat` uses).
            let attacking = state
                .combat
                .as_ref()
                .is_some_and(|c| c.attackers.iter().any(|a| a.object_id == card));
            assert_eq!(
                attacking, expect_tapped,
                "enchantment={is_enchantment}: attacking rider must be gated on the moved object's type (CR 508.4 / CR 614.12)"
            );
        }
    }

    /// March of the Machines — verbatim Oracle text.
    const MARCH_OF_THE_MACHINES: &str = "Each noncreature artifact is an artifact creature with \
         power and toughness each equal to its mana value. (Equipment that's a creature can't \
         equip a creature.)";

    /// Enchanted Evening — verbatim Oracle text.
    const ENCHANTED_EVENING: &str =
        "All permanents are enchantments in addition to their other types.";

    /// A noncreature artifact card (mana value 1) in `owner`'s graveyard.
    fn graveyard_noncreature_artifact(state: &mut GameState, owner: PlayerId) -> ObjectId {
        let id = create_object(
            state,
            CardId(900),
            owner,
            "Graveyard Artifact".to_string(),
            Zone::Graveyard,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.base_card_types = obj.card_types.clone();
        obj.mana_cost = crate::types::mana::ManaCost::Cost {
            generic: 1,
            shards: vec![],
        };
        obj.base_mana_cost = obj.mana_cost.clone();
        id
    }

    fn typed(type_filter: TypeFilter) -> TargetFilter {
        TargetFilter::Typed(TypedFilter::new(type_filter))
    }

    /// A graveyard-to-`destination` `ChangeZone` carrying a conditional
    /// "if a creature enters this way, +1/+1 counter" entry gate.
    fn conditional_creature_counter_move(
        destination: Zone,
        enters_under: Option<ControllerRef>,
        targets: Vec<TargetRef>,
    ) -> (
        ResolvedAbility,
        Vec<(TargetFilter, CounterType, QuantityExpr)>,
    ) {
        let conditional = vec![(
            typed(TypeFilter::Creature),
            CounterType::Plus1Plus1,
            QuantityExpr::Fixed { value: 1 },
        )];
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: conditional.clone(),
                face_down_profile: None,
                enters_modified_if: None,
            },
            targets,
            ObjectId(100),
            PlayerId(0),
        );
        (ability, conditional)
    }

    /// CR 614.12 (V-P4, destination axis): the conditional entry-counter gate
    /// reads the projected entrant only on battlefield entry. On a March of the
    /// Machines board a graveyard noncreature artifact would be a creature on the
    /// battlefield, so the battlefield move gets the counter; the same ability
    /// moving it to exile reads the card where it is (not a creature) and gets
    /// none. Reverting the projection flips the battlefield arm to `[]`.
    #[test]
    fn conditional_entry_counters_project_only_on_battlefield_entry() {
        let mut scenario = crate::game::scenario::GameScenario::new();
        scenario.add_enchantment_from_oracle(
            PlayerId(0),
            "March of the Machines",
            MARCH_OF_THE_MACHINES,
        );
        let mut runner = scenario.build();
        let state = runner.state_mut();
        let artifact = graveyard_noncreature_artifact(state, PlayerId(0));

        let (to_battlefield, conditional) =
            conditional_creature_counter_move(Zone::Battlefield, None, vec![]);
        assert_eq!(
            enter_with_counters_for_object(state, &to_battlefield, artifact, &[], &conditional),
            vec![(CounterType::Plus1Plus1, 1)],
            "battlefield entry must read the March-projected creature (CR 614.12)"
        );

        let (to_exile, conditional) = conditional_creature_counter_move(Zone::Exile, None, vec![]);
        assert_eq!(
            enter_with_counters_for_object(state, &to_exile, artifact, &[], &conditional),
            vec![],
            "a non-battlefield destination keeps the read of the card where it is"
        );
    }

    /// CR 110.2a + CR 614.12 (V-P5, controller axis): the projection places the
    /// entrant under the controller it will enter under. P1 controls a static
    /// "artifacts you control are creatures"; P0 owns the graveyard noncreature
    /// artifact. With no `enters_under` it enters under its owner P0, P1's static
    /// doesn't apply, and no counter; with `enters_under: TargetPlayer` and P1
    /// targeted it enters under P1, the static applies, and it gets the counter.
    /// No P0-controlled static exists, so the override is the only route to the
    /// counter.
    #[test]
    fn conditional_entry_counters_project_under_entering_controller() {
        let mut scenario = crate::game::scenario::GameScenario::new();
        scenario
            .add_enchantment_from_oracle(PlayerId(1), "Artifact Animator", "")
            .with_static_definition(
                crate::types::ability::StaticDefinition::continuous()
                    .affected(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Artifact],
                        controller: Some(ControllerRef::You),
                        properties: vec![],
                    }))
                    .modifications(vec![
                        crate::types::ability::ContinuousModification::AddType {
                            core_type: CoreType::Creature,
                        },
                    ]),
            );
        let mut runner = scenario.build();
        let state = runner.state_mut();
        let artifact = graveyard_noncreature_artifact(state, PlayerId(0));

        let (owner_entry, conditional) =
            conditional_creature_counter_move(Zone::Battlefield, None, vec![]);
        assert_eq!(
            enter_with_counters_for_object(state, &owner_entry, artifact, &[], &conditional),
            vec![],
            "entering under its owner P0, P1's static must not apply"
        );

        let (override_entry, conditional) = conditional_creature_counter_move(
            Zone::Battlefield,
            Some(ControllerRef::TargetPlayer),
            vec![TargetRef::Player(PlayerId(1))],
        );
        assert_eq!(
            enter_with_counters_for_object(state, &override_entry, artifact, &[], &conditional),
            vec![(CounterType::Plus1Plus1, 1)],
            "entering under P1 (CR 110.2a), P1's static applies on the projection"
        );
    }

    /// CR 614.12: a paused multi-object `ChangeZone` resume reads each entrant
    /// through the paused move's own entry descriptor, not the resolving stack
    /// root. Here the root is a `Draw` whose sub-ability returns up to two
    /// graveyard noncreature artifacts to the battlefield with the "if a creature
    /// enters this way" gate, chosen at resolution. On a March of the Machines
    /// board each would be a creature on the battlefield, so both get the counter.
    /// REVERT: deriving the `EffectZoneChoice` precompute's `EntryGateContext`
    /// from the root (`Draw`, no battlefield entry) instead of the paused move's
    /// own descriptor drops the projection and both enter with no counter.
    #[test]
    fn paused_multi_object_resume_projects_the_paused_move() {
        let mut scenario = crate::game::scenario::GameScenario::new();
        scenario.add_enchantment_from_oracle(
            PlayerId(0),
            "March of the Machines",
            MARCH_OF_THE_MACHINES,
        );
        let mut runner = scenario.build();
        let state = runner.state_mut();
        let first = graveyard_noncreature_artifact(state, PlayerId(0));
        let second = graveyard_noncreature_artifact(state, PlayerId(0));

        let mut move_ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Artifact],
                    controller: Some(ControllerRef::You),
                    properties: vec![FilterProp::InZone {
                        zone: Zone::Graveyard,
                    }],
                }),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![(
                    typed(TypeFilter::Creature),
                    CounterType::Plus1Plus1,
                    QuantityExpr::Fixed { value: 1 },
                )],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        move_ability.multi_target = Some(MultiTargetSpec::fixed(0, 2));
        move_ability.target_choice_timing = TargetChoiceTiming::Resolution;
        let root = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(move_ability.clone());
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(1000),
            controller: PlayerId(0),
            source_id: ObjectId(100),
            kind: StackEntryKind::TriggeredAbility {
                source_id: ObjectId(100),
                ability: Box::new(root),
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

        let mut events = Vec::new();
        resolve(state, &move_ability, &mut events).unwrap();
        assert!(
            matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }),
            "premise: the move pauses for its resolution-time choice, got {:?}",
            state.waiting_for
        );
        apply_as_current(
            state,
            GameAction::SelectCards {
                cards: vec![first, second],
            },
        )
        .expect("the paused move resumes with both chosen artifacts");

        for id in [first, second] {
            assert_eq!(state.objects[&id].zone, Zone::Battlefield);
            assert_eq!(
                state.objects[&id]
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0),
                1,
                "the March-projected entrant gets the gated counter (CR 614.12)"
            );
        }
    }

    /// Rusted Relic {4} Artifact — verbatim Oracle text.
    const RUSTED_RELIC: &str = "Metalcraft \u{2014} This artifact is a 5/5 Golem artifact \
         creature as long as you control three or more artifacts.";

    /// Ornithopter {0} Artifact Creature — Thopter 0/2 — verbatim Oracle text.
    const ORNITHOPTER: &str = "Flying";

    /// Stage `id` as a card whose core types are exactly `core_types`, with no
    /// printed power/toughness unless it is a creature card.
    fn set_core_types(state: &mut GameState, id: ObjectId, core_types: &[CoreType]) {
        let obj = state.objects.get_mut(&id).expect("fixture present");
        obj.card_types.core_types = core_types.to_vec();
        obj.base_card_types = obj.card_types.clone();
        if !core_types.contains(&CoreType::Creature) {
            obj.set_power(None);
            obj.set_toughness(None);
            obj.set_copiable_base_power(None);
            obj.set_copiable_base_toughness(None);
        }
    }

    /// A graveyard Rusted Relic owned by P0 (core types fixed after `build`).
    fn add_graveyard_rusted_relic(scenario: &mut crate::game::scenario::GameScenario) -> ObjectId {
        scenario
            .add_creature_to_graveyard(PlayerId(0), "Rusted Relic", 0, 0)
            .with_mana_cost(crate::types::mana::ManaCost::Cost {
                generic: 4,
                shards: vec![],
            })
            .from_oracle_text(RUSTED_RELIC)
            .id()
    }

    /// A graveyard Ornithopter owned by P0 (core types fixed after `build`).
    fn add_graveyard_ornithopter(scenario: &mut crate::game::scenario::GameScenario) -> ObjectId {
        scenario
            .add_creature_to_graveyard(PlayerId(0), "Ornithopter", 0, 2)
            .with_mana_cost(crate::types::mana::ManaCost::Cost {
                generic: 0,
                shards: vec![],
            })
            .from_oracle_text(ORNITHOPTER)
            .id()
    }

    /// A graveyard March of the Machines owned by P0 (core types fixed after `build`).
    fn add_graveyard_march(scenario: &mut crate::game::scenario::GameScenario) -> ObjectId {
        scenario
            .add_creature_to_graveyard(PlayerId(0), "March of the Machines", 0, 0)
            .with_mana_cost(crate::types::mana::ManaCost::Cost {
                generic: 3,
                shards: vec![crate::types::mana::ManaCostShard::Blue],
            })
            .from_oracle_text(MARCH_OF_THE_MACHINES)
            .id()
    }

    fn plus_one_counters(state: &GameState, id: ObjectId) -> u32 {
        state.objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    }

    fn is_creature(state: &GameState, id: ObjectId) -> bool {
        state.objects[&id]
            .card_types
            .core_types
            .contains(&CoreType::Creature)
    }

    /// R4c: the staged ChangeZone family owner wherever it sits on the stack
    /// (the ChangeZone marker is below the `BatchDelivery`, which may itself
    /// sit below a live delivery child). The batch is the delivery authority;
    /// the legacy `pending` carrier is absent from this shape.
    fn staged_change_zone(
        state: &GameState,
    ) -> Option<&crate::types::game_state::PendingBatchDeliveries> {
        state.resolution_stack.iter().find_map(|frame| match frame {
            crate::types::resolution::ResolutionFrame::BatchDelivery(batch)
                if batch.is_change_zone_population() =>
            {
                Some(&**batch)
            }
            _ => None,
        })
    }

    /// CR 101.4c + CR 616.1: the staged population's sweep consulted every
    /// member, and `player` holds the decisions about `objects` (announcement
    /// order). Pin that prompt exactly, then make the decision about `first`
    /// first, which publishes it.
    fn answer_decision_order(
        state: &mut GameState,
        player: PlayerId,
        objects: &[ObjectId],
        first: ObjectId,
    ) {
        assert_eq!(
            state.waiting_for,
            WaitingFor::ReplacementDecisionOrder {
                player,
                objects: objects.to_vec(),
            },
            "the chooser holds one decision per listed member"
        );
        apply_as_current(state, GameAction::SelectCards { cards: vec![first] })
            .expect("the chooser picks which held decision to make first");
    }

    /// CR 101.4c + CR 616.1: publish the next of `held` (the members whose
    /// decisions `player` still holds, in announcement order), making them in
    /// announcement order. With two or more held, `player` first chooses which
    /// to make (and chooses again after every answer);
    /// the last one is published without a selection. Either way the
    /// published choice is about that member.
    fn publish_next_held_decision(
        state: &mut GameState,
        player: PlayerId,
        held: &mut Vec<ObjectId>,
    ) {
        let next = held[0];
        if held.len() >= 2 {
            answer_decision_order(state, player, held, next);
        }
        held.remove(0);
        assert_eq!(
            state
                .pending_replacement
                .as_ref()
                .and_then(|pending| pending.proposed.affected_object_id()),
            Some(next),
            "the published choice is about the selected member"
        );
    }

    /// R4c: the staged member requests still awaiting consultation, projected
    /// into the legacy `ChangeZoneMemberEntry` shape for the readers below.
    /// Each value is the same one the legacy carrier held (the request IS the
    /// pre-event entry the staged producer resolved).
    fn staged_unconsulted_member_entries(state: &GameState) -> Option<Vec<ChangeZoneMemberEntry>> {
        let batch = staged_change_zone(state)?;
        Some(
            batch
                .requests
                .iter()
                .map(|request| ChangeZoneMemberEntry {
                    object_id: request.object_id,
                    enter_with_counters: request.enter_with_counters.clone(),
                    enter_tapped: request.enter_tapped,
                    enters_attacking: request.enters_attacking,
                })
                .collect(),
        )
    }

    /// CR 616.1 + CR 101.4: the members the staged sweep approved, each
    /// approved event's pre-event entry projected into the legacy
    /// `ChangeZoneMemberEntry` shape. Since the live scheduler consults every
    /// member before any decision is asked, a member needing no choice carries
    /// its pre-event entry on its approved event, not on an unconsulted request.
    fn staged_approved_member_entries(state: &GameState) -> Option<Vec<ChangeZoneMemberEntry>> {
        let staged = staged_change_zone(state)?.staged.as_ref()?;
        Some(
            staged
                .members
                .iter()
                .filter(|member| {
                    member.state == crate::types::game_state::StagedBatchMemberState::Approved
                })
                .map(|member| match &member.approved_event {
                    Some(ProposedEvent::ZoneChange {
                        object_id,
                        enter_with_counters,
                        enter_tapped,
                        enters_attacking,
                        ..
                    }) => ChangeZoneMemberEntry {
                        object_id: *object_id,
                        enter_with_counters: enter_with_counters.clone(),
                        enter_tapped: *enter_tapped,
                        enters_attacking: *enters_attacking,
                    },
                    other => panic!("an approved member carries its zone change, got {other:?}"),
                })
                .collect(),
        )
    }

    /// R4c: the asking member's request (the member whose delivery authority
    /// carries the pause context). CR 616.1: since the live scheduler, the
    /// member being asked is `StagedBatchDelivery::asking`, an identity; the
    /// cursor is only the sweep position, past every member once the sweep
    /// has consulted them all.
    fn staged_current_member_request(
        state: &GameState,
    ) -> Option<&crate::types::game_state::PendingBatchZoneMoveRequest> {
        let batch = staged_change_zone(state)?;
        let staged = batch.staged.as_ref()?;
        let asking = staged.asking?;
        staged
            .members
            .iter()
            .find(|member| member.identity == asking)
            .map(|member| &member.request)
    }

    /// The parked `ChangeZone` iteration wherever it sits on the resolution
    /// stack (a replacement pause may park it below a child frame).
    fn parked_change_zone_iteration(
        state: &GameState,
    ) -> Option<&crate::types::game_state::PendingChangeZoneIteration> {
        state
            .resolution_stack
            .iter()
            .filter_map(|frame| match frame {
                crate::types::resolution::ResolutionFrame::ChangeZone(frame) => {
                    frame.pending.as_ref()
                }
                _ => None,
            })
            .last()
    }

    /// A graveyard-to-battlefield `ChangeZone` over `targets` carrying an
    /// optional "if a creature enters this way, +1/+1 counter" gate and an
    /// optional creature-gated tapped rider.
    fn gated_graveyard_return(
        targets: &[ObjectId],
        counter_gate: bool,
        tapped_rider_gate: bool,
    ) -> ResolvedAbility {
        let conditional = if counter_gate {
            vec![(
                typed(TypeFilter::Creature),
                CounterType::Plus1Plus1,
                QuantityExpr::Fixed { value: 1 },
            )]
        } else {
            vec![]
        };
        ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: if tapped_rider_gate {
                    crate::types::zones::EtbTapState::Tapped
                } else {
                    crate::types::zones::EtbTapState::Unspecified
                },
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: conditional,
                face_down_profile: None,
                enters_modified_if: tapped_rider_gate.then(|| typed(TypeFilter::Creature)),
            },
            targets.iter().map(|&id| TargetRef::Object(id)).collect(),
            ObjectId(100),
            PlayerId(0),
        )
    }

    /// Set a `Draw` root whose sub-ability is `move_ability` as the resolving
    /// stack entry, so any root-bound read sees a non-move root.
    fn set_draw_root(state: &mut GameState, move_ability: &ResolvedAbility) {
        let root = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(move_ability.clone());
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(1000),
            controller: PlayerId(0),
            source_id: ObjectId(100),
            kind: StackEntryKind::TriggeredAbility {
                source_id: ObjectId(100),
                ability: Box::new(root),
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
    }

    /// CR 603.6a + CR 614.12 (targeted loop): one event puts every target onto
    /// the battlefield, so each member's entry gate reads the board before any
    /// member moved. With two other artifacts, P0 controls two before the event,
    /// so Rusted Relic's metalcraft is off as it would enter and it is not a
    /// creature: no counter, in either target order. Ornithopter is a creature
    /// either way and gets the counter (reach: the gate ran). After the event
    /// P0 controls four artifacts, so the Relic is a 5/5 creature. With three
    /// other artifacts metalcraft already holds before the event: the Relic gets
    /// the counter (positive control).
    /// REVERT: computing each member's counters inside the loop, after earlier
    /// members moved, lets the Ornithopter count toward metalcraft and gives the
    /// Relic a counter in row (a).
    #[test]
    fn multi_object_gated_move_reads_the_pre_event_population() {
        for (anchors, relic_first, relic_counters) in
            [(2usize, false, 0), (2, true, 0), (3, false, 1)]
        {
            let mut scenario = crate::game::scenario::GameScenario::new();
            let relic = add_graveyard_rusted_relic(&mut scenario);
            let orni = add_graveyard_ornithopter(&mut scenario);
            for i in 0..anchors {
                scenario.add_artifact_from_oracle(PlayerId(0), &format!("Artifact Anchor {i}"), "");
            }
            let mut runner = scenario.build();
            let state = runner.state_mut();
            set_core_types(state, relic, &[CoreType::Artifact]);
            set_core_types(state, orni, &[CoreType::Artifact, CoreType::Creature]);

            let targets = if relic_first {
                [relic, orni]
            } else {
                [orni, relic]
            };
            let ability = gated_graveyard_return(&targets, true, false);
            let mut events = Vec::new();
            resolve(state, &ability, &mut events).unwrap();

            let row = format!("anchors={anchors} relic_first={relic_first}");
            assert_eq!(state.objects[&relic].zone, Zone::Battlefield, "{row}");
            assert_eq!(state.objects[&orni].zone, Zone::Battlefield, "{row}");
            assert_eq!(
                plus_one_counters(state, orni),
                1,
                "{row}: reach — Ornithopter is a creature, so the gate gives it the counter"
            );
            assert_eq!(
                plus_one_counters(state, relic),
                relic_counters,
                "{row}: the Relic's gate reads the artifacts P0 controlled before the event"
            );
            assert!(
                is_creature(state, relic),
                "{row}: reach — metalcraft holds after the event"
            );
        }
    }

    /// CR 603.6a + CR 614.12 (`EffectZoneChoice` resume): the same pre-event
    /// reading when the members are chosen at resolution under a non-move root.
    /// Two other artifacts: Ornithopter gets the counter, Rusted Relic does not,
    /// in either selection order, and the Relic is a creature after the event.
    /// Choosing no cards (up to two) moves nothing and leaves no parked frame.
    /// REVERT: computing each chosen member's counters inside the handler's move
    /// loop gives the Relic a counter once the Ornithopter has entered.
    #[test]
    fn multi_object_gated_choice_reads_the_pre_event_population() {
        for selection in [Some(false), Some(true), None] {
            let mut scenario = crate::game::scenario::GameScenario::new();
            let relic = add_graveyard_rusted_relic(&mut scenario);
            let orni = add_graveyard_ornithopter(&mut scenario);
            for i in 0..2 {
                scenario.add_artifact_from_oracle(PlayerId(0), &format!("Artifact Anchor {i}"), "");
            }
            let mut runner = scenario.build();
            let state = runner.state_mut();
            set_core_types(state, relic, &[CoreType::Artifact]);
            set_core_types(state, orni, &[CoreType::Artifact, CoreType::Creature]);

            let mut move_ability = ResolvedAbility::new(
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: Some(Zone::Graveyard),
                    destination: Zone::Battlefield,
                    target: TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Artifact],
                        controller: Some(ControllerRef::You),
                        properties: vec![FilterProp::InZone {
                            zone: Zone::Graveyard,
                        }],
                    }),
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: true,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![(
                        typed(TypeFilter::Creature),
                        CounterType::Plus1Plus1,
                        QuantityExpr::Fixed { value: 1 },
                    )],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            );
            move_ability.multi_target = Some(MultiTargetSpec::fixed(0, 2));
            move_ability.target_choice_timing = TargetChoiceTiming::Resolution;
            set_draw_root(state, &move_ability);

            let mut events = Vec::new();
            resolve(state, &move_ability, &mut events).unwrap();
            assert!(
                matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }),
                "premise: the move pauses for its resolution-time choice, got {:?}",
                state.waiting_for
            );
            let cards = match selection {
                Some(false) => vec![orni, relic],
                Some(true) => vec![relic, orni],
                None => vec![],
            };
            apply_as_current(state, GameAction::SelectCards { cards })
                .expect("the paused move resumes with the chosen artifacts");

            let Some(relic_first) = selection else {
                assert_eq!(state.objects[&relic].zone, Zone::Graveyard);
                assert_eq!(state.objects[&orni].zone, Zone::Graveyard);
                assert!(
                    parked_change_zone_iteration(state).is_none(),
                    "an empty selection leaves no parked ChangeZone iteration"
                );
                continue;
            };
            let row = format!("relic_first={relic_first}");
            assert_eq!(state.objects[&relic].zone, Zone::Battlefield, "{row}");
            assert_eq!(state.objects[&orni].zone, Zone::Battlefield, "{row}");
            assert_eq!(
                plus_one_counters(state, orni),
                1,
                "{row}: reach — the Ornithopter's gate ran"
            );
            assert_eq!(
                plus_one_counters(state, relic),
                0,
                "{row}: the Relic's gate reads the artifacts P0 controlled before the event"
            );
            assert!(
                is_creature(state, relic),
                "{row}: reach — metalcraft holds after the event"
            );
        }
    }

    /// CR 603.6a + CR 614.12: a co-entering permanent's static is not a
    /// continuous effect that already exists when another member's entry gate
    /// is checked. March of the Machines and a noncreature artifact return
    /// together with no March on the battlefield: the artifact would not be a
    /// creature as it enters, so the counter gate gives it nothing and the
    /// creature-gated tapped rider leaves it untapped. Once March is on the
    /// battlefield the artifact is a 1/1 creature, plus any counter (reach). With a March already
    /// on the battlefield the artifact would be a creature as it enters: it
    /// gets the counter and enters tapped (positive controls).
    /// REVERT: computing the counters per iteration gives the counters arm a
    /// counter; leaving `effective_enter_mods` inside the mover reads the live
    /// board with the co-entering March present and taps the artifact.
    #[test]
    fn co_entering_static_is_not_an_existing_effect_for_entry_gates() {
        for rider_arm in [false, true] {
            for existing_march in [false, true] {
                let mut scenario = crate::game::scenario::GameScenario::new();
                let march = add_graveyard_march(&mut scenario);
                if existing_march {
                    scenario.add_enchantment_from_oracle(
                        PlayerId(0),
                        "March of the Machines",
                        MARCH_OF_THE_MACHINES,
                    );
                }
                let mut runner = scenario.build();
                let state = runner.state_mut();
                set_core_types(state, march, &[CoreType::Enchantment]);
                let artifact = graveyard_noncreature_artifact(state, PlayerId(0));

                let ability = gated_graveyard_return(&[march, artifact], !rider_arm, rider_arm);
                let mut events = Vec::new();
                resolve(state, &ability, &mut events).unwrap();

                let row = format!("rider_arm={rider_arm} existing_march={existing_march}");
                assert_eq!(state.objects[&march].zone, Zone::Battlefield, "{row}");
                assert_eq!(state.objects[&artifact].zone, Zone::Battlefield, "{row}");
                assert!(
                    is_creature(state, artifact),
                    "{row}: reach — March applies once it is on the battlefield"
                );
                // March sets it to 1/1 (mana value 1); a +1/+1 counter adds to that.
                let pt = 1 + i32::try_from(plus_one_counters(state, artifact)).unwrap();
                assert_eq!(
                    (
                        state.objects[&artifact].power(Reader::Outside),
                        state.objects[&artifact].toughness(Reader::Outside)
                    ),
                    (Some(pt), Some(pt)),
                    "{row}: reach — March makes the artifact a 1/1 creature after the event"
                );
                assert_eq!(plus_one_counters(state, march), 0, "{row}");
                if rider_arm {
                    assert_eq!(
                        state.objects[&artifact].tapped, existing_march,
                        "{row}: the tapped rider reads the board before the event"
                    );
                    assert!(!state.objects[&march].tapped, "{row}: March is no creature");
                } else {
                    assert_eq!(
                        plus_one_counters(state, artifact),
                        u32::from(existing_march),
                        "{row}: the counter gate reads the board before the event"
                    );
                }
            }
        }
    }

    /// A shock-style "pay 2 life or enter tapped" permanent card in `owner`'s
    /// graveyard with exactly `core_types`.
    fn add_shock_in_graveyard_for_test(
        state: &mut GameState,
        id: u64,
        owner: PlayerId,
        core_types: &[CoreType],
    ) -> ObjectId {
        use crate::game::game_object::GameObject;
        use crate::types::ability::AbilityCost;

        let obj_id = ObjectId(id);
        let mut obj = GameObject::new(
            obj_id,
            CardId(id),
            owner,
            format!("Shock {id}"),
            Zone::Graveyard,
        );
        obj.card_types.core_types = core_types.to_vec();
        obj.base_card_types = obj.card_types.clone();
        let repl = ReplacementDefinition::new(ReplacementEvent::Moved)
            .mode(ReplacementMode::MayCost {
                cost: AbilityCost::PayLife {
                    amount: QuantityExpr::Fixed { value: 2 },
                },
                decline: Some(Box::new(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::SetTapState {
                        target: TargetFilter::SelfRef,
                        scope: EffectScope::Single,
                        state: TapStateChange::Tap,
                    },
                ))),
            })
            .valid_card(TargetFilter::SelfRef);
        obj.replacement_definitions = vec![repl].into();
        state.objects.insert(obj_id, obj);
        state
            .players
            .iter_mut()
            .find(|p| p.id == owner)
            .unwrap()
            .graveyard
            .push_back(obj_id);
        obj_id
    }

    /// CR 603.6a + CR 614.12 (mid-loop pause drain): a targeted multi-object
    /// move parks on the first member's shock replacement and resumes through
    /// `drain_pending_change_zone_iteration`, under a non-move (`Draw`) root.
    /// Row (a): two other artifacts; the parked carrier holds each remaining
    /// member's pre-event entry (Relic none, Ornithopter the counter). Since the
    /// live scheduler (CR 616.1 + CR 101.4) consults every member before the
    /// shock's choice is asked, those entries ride the other members' approved
    /// events instead of unconsulted requests; the property is the same: they
    /// were fixed before the event, not recomputed by the drain. After
    /// the decline the drain applies them: the shock artifact land, now on the
    /// battlefield, does not count toward the Relic's metalcraft. Row (b): with
    /// March on the battlefield, the remaining noncreature artifact keeps the
    /// counter resolved from the move's own descriptor, not the root's.
    /// REVERT: recomputing in the drain against the live board counts the shock
    /// artifact land and gives the Relic a counter in row (a); recomputing from
    /// the root descriptor (`Draw`, no battlefield entry) gives row (b) none.
    #[test]
    fn paused_multi_object_drain_applies_pre_event_entries_under_a_non_move_root() {
        for row_a in [true, false] {
            let mut scenario = crate::game::scenario::GameScenario::new();
            let relic = add_graveyard_rusted_relic(&mut scenario);
            let orni = add_graveyard_ornithopter(&mut scenario);
            if row_a {
                for i in 0..2 {
                    scenario.add_artifact_from_oracle(
                        PlayerId(0),
                        &format!("Artifact Anchor {i}"),
                        "",
                    );
                }
            } else {
                scenario.add_enchantment_from_oracle(
                    PlayerId(0),
                    "March of the Machines",
                    MARCH_OF_THE_MACHINES,
                );
            }
            let mut runner = scenario.build();
            let state = runner.state_mut();
            set_core_types(state, relic, &[CoreType::Artifact]);
            set_core_types(state, orni, &[CoreType::Artifact, CoreType::Creature]);
            state.active_player = PlayerId(0);
            state.priority_player = PlayerId(0);

            let (shock, rest) = if row_a {
                let shock = add_shock_in_graveyard_for_test(
                    state,
                    701,
                    PlayerId(0),
                    &[CoreType::Artifact, CoreType::Land],
                );
                (shock, vec![relic, orni])
            } else {
                let shock =
                    add_shock_in_graveyard_for_test(state, 701, PlayerId(0), &[CoreType::Land]);
                let artifact = graveyard_noncreature_artifact(state, PlayerId(0));
                (shock, vec![artifact])
            };
            let mut targets = vec![shock];
            targets.extend(rest.iter().copied());
            let ability = gated_graveyard_return(&targets, true, false);
            set_draw_root(state, &ability);

            let mut events = Vec::new();
            resolve(state, &ability, &mut events).unwrap();
            assert!(
                matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
                "premise: the shock member parks the targeted loop, got {:?}",
                state.waiting_for
            );

            let unconditional =
                |object_id, counters: Vec<(CounterType, u32)>| ChangeZoneMemberEntry {
                    object_id,
                    enter_with_counters: counters,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                };
            let expected_remaining = if row_a {
                vec![
                    unconditional(relic, vec![]),
                    unconditional(orni, vec![(CounterType::Plus1Plus1, 1)]),
                ]
            } else {
                vec![unconditional(rest[0], vec![(CounterType::Plus1Plus1, 1)])]
            };
            // CR 616.1 + CR 101.4: the sweep consulted every member before the
            // shock's choice was asked, so no request is left unconsulted and
            // each remaining member's pre-event entry rides its approved event.
            assert_eq!(
                staged_unconsulted_member_entries(state),
                Some(Vec::new()),
                "row_a={row_a}: the sweep leaves no member unconsulted"
            );
            assert_eq!(
                staged_approved_member_entries(state),
                Some(expected_remaining),
                "row_a={row_a}: the parked carrier holds each member's pre-event entry"
            );

            apply_as_current(state, GameAction::ChooseReplacement { index: 1 })
                .expect("decline the shock payment");

            assert_eq!(state.objects[&shock].zone, Zone::Battlefield);
            assert!(
                state.objects[&shock].tapped,
                "reach: the declined shock enters tapped"
            );
            for id in &rest {
                assert_eq!(state.objects[id].zone, Zone::Battlefield, "row_a={row_a}");
            }
            if row_a {
                assert_eq!(
                    plus_one_counters(state, orni),
                    1,
                    "reach — the Ornithopter applies its carried counter"
                );
                assert_eq!(
                    plus_one_counters(state, relic),
                    0,
                    "the co-entered shock artifact land must not count toward metalcraft"
                );
                assert!(
                    is_creature(state, relic),
                    "reach — metalcraft holds after the event"
                );
            } else {
                assert_eq!(
                    plus_one_counters(state, rest[0]),
                    1,
                    "the March-projected artifact keeps the counter from the move's descriptor"
                );
            }
            assert!(
                parked_change_zone_iteration(state).is_none(),
                "row_a={row_a}: the drained iteration retires its frame"
            );
        }
    }

    /// Synthetic (no printed card): a multi-target graveyard return cast through
    /// the real stack, so a paused carrier has a resolving spell entry.
    const MASS_RETURN: &str =
        "Return up to three target permanent cards from your graveyard to the battlefield.";

    /// Gives the committed Mass Return move ungated, non-default entry
    /// modifications: it enters attacking with two +1/+1 counters.
    fn attacking_with_two_counters(effect: &mut Effect) {
        let Effect::ChangeZone {
            enters_attacking,
            enter_with_counters,
            ..
        } = effect
        else {
            panic!("premise: Mass Return resolves a ChangeZone, got {effect:?}");
        };
        *enters_attacking = true;
        *enter_with_counters = vec![(CounterType::Plus1Plus1, QuantityExpr::Fixed { value: 2 })];
    }

    /// Casts [`MASS_RETURN`] on a shock-style land, a Rusted Relic and an
    /// Ornithopter from P0's graveyard, applies `mods` to the committed move,
    /// and passes priority until the shock member parks the loop on its
    /// `ReplacementChoice`. With `shock_first` the Relic and the Ornithopter are
    /// the parked carrier's unprocessed members; otherwise the shock is the last
    /// member and the carrier's `remaining` is empty. Returns the paused state
    /// and `(shock, relic, orni)`.
    fn paused_mass_return(
        mods: impl FnOnce(&mut Effect),
        shock_first: bool,
    ) -> (GameState, ObjectId, ObjectId, ObjectId) {
        let mut scenario = crate::game::scenario::GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let spell = scenario
            .add_spell_to_hand_from_oracle(PlayerId(0), "Mass Return", false, MASS_RETURN)
            .id();
        let relic = add_graveyard_rusted_relic(&mut scenario);
        let orni = add_graveyard_ornithopter(&mut scenario);
        let mut runner = scenario.build();
        let state = runner.state_mut();
        set_core_types(state, relic, &[CoreType::Artifact]);
        set_core_types(state, orni, &[CoreType::Artifact, CoreType::Creature]);
        let shock = add_shock_in_graveyard_for_test(state, 701, PlayerId(0), &[CoreType::Land]);
        let targets = if shock_first {
            [shock, relic, orni]
        } else {
            [relic, orni, shock]
        };

        let mut commit = runner.cast(spell).target_objects(&targets).commit();
        {
            let stack = &mut commit.state_mut().stack;
            let top = stack.len() - 1;
            let ability = stack
                .get_mut(top)
                .and_then(StackEntry::ability_mut)
                .expect("premise: the committed spell carries its ability");
            mods(&mut ability.effect);
        }
        for _ in 0..6 {
            if matches!(
                commit.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ) {
                break;
            }
            commit
                .act(GameAction::PassPriority)
                .expect("priority passes while Mass Return resolves");
        }
        assert!(
            matches!(
                commit.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ),
            "premise: the shock member parks the loop, got {:?}",
            commit.state().waiting_for
        );
        // R4c addendum (c): the legacy wire/migration rows need an EXPLICIT
        // legacy `PendingChangeZoneIteration.pending` carrier, not the staged
        // producer's batch shape. Convert the parked staged owner into the
        // legacy carrier for this fixture only; production never does this.
        assert!(
            commit.state().resolution_stack.iter().any(|frame| matches!(
                frame,
                crate::types::resolution::ResolutionFrame::BatchDelivery(batch)
                    if batch.is_change_zone_population()
            )),
            "premise: the production producer parks the staged ChangeZone owner"
        );
        downgrade_staged_change_zone_to_legacy(commit.state_mut());
        assert_eq!(
            commit
                .state()
                .resolution_stack
                .iter()
                .map(crate::types::resolution::ResolutionFrame::kind)
                .collect::<Vec<_>>(),
            vec![crate::types::resolution::FrameKind::ChangeZone],
            "premise: the parked ChangeZone owns the only resolution frame"
        );
        (commit.state().clone(), shock, relic, orni)
    }

    /// R4c addendum (c): test-only conversion of one parked staged ChangeZone
    /// owner into the legacy `PendingChangeZoneIteration` carrier, so the
    /// old-save wire/migration rows keep testing the legacy shape.
    ///
    /// The legacy carrier paused on one member and left every LATER member
    /// unprocessed. Since the live scheduler (CR 616.1 + CR 101.4) the staged
    /// sweep has already consulted those later members, so a member needing no
    /// choice is `Approved` rather than `Unconsulted`; the legacy `remaining`
    /// is therefore every undelivered member after the asking one, whatever
    /// its staged state, carrying its own request exactly as before.
    fn downgrade_staged_change_zone_to_legacy(state: &mut GameState) {
        let owner = state
            .resolution_stack
            .take_active_batch_delivery()
            .expect("staged frame")
            .expect("staged owner");
        let _ = state
            .take_active_change_zone_frame()
            .expect("the ChangeZone marker is exposed below the batch");
        let staged = owner.staged.as_ref().expect("staged payload");
        let asking = staged
            .asking
            .expect("the legacy pause is the asking member's");
        let paused = staged
            .members
            .iter()
            .position(|member| member.identity == asking)
            .expect("the asking member is in the cohort");
        let remaining = staged.members[paused + 1..]
            .iter()
            .filter(|member| {
                matches!(
                    member.state,
                    StagedBatchMemberState::Unconsulted | StagedBatchMemberState::Approved
                )
            })
            .map(|member| ChangeZoneMemberEntry {
                object_id: member.identity.object_id,
                enter_with_counters: member.request.enter_with_counters.clone(),
                enter_tapped: member.request.enter_tapped,
                enters_attacking: member.request.enters_attacking,
            })
            .collect();
        state.push_change_zone_frame(crate::types::resolution::ChangeZoneFrame {
            pending: Some(crate::types::game_state::PendingChangeZoneIteration {
                library_reorder: None,
                pending_return_result_producer: None,
                logical_zone_change_group: owner.logical_zone_change_group,
                paused_current: owner.paused_current,
                remaining,
                source_id: owner.source_id.unwrap_or(ObjectId(0)),
                controller: PlayerId(0),
                performed_by: PlayerId(0),
                origin: None,
                destination: owner.destination,
                enter_transformed: false,
                enters_under_player: None,
                duration: None,
                track_exiled_by_source: false,
                face_down_in_exile: crate::types::ability::ExileConcealment::Public,
                moved_count: None,
                face_down_profile: None,
                with_entry_effect: None,
                host_restriction: None,
                library_placement: owner.library_placement,
                library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
                enter_attached_to: None,
                effect_kind: EffectKind::ChangeZone,
            }),
            devour_eligible_snapshot: None,
            awaiting_batch: None,
        });
    }

    /// Restores `wire` through the public persisted-state reader exactly as a
    /// production loader does: decode, checked preparation, finalization.
    fn restore_persisted(wire: serde_json::Value) -> Result<GameState, String> {
        serde_json::from_value::<crate::types::game_state::PersistedGameState>(wire)
            .map_err(|error| error.to_string())?
            .prepare_for_restore(crate::types::game_state::PersistedRestoreFinalization::Immediate)
            .map_err(|error| error.to_string())?
            .finalize_immediately()
            .map_err(|error| error.to_string())
    }

    /// `state` written by both public persisted-state envelopes: the raw wire
    /// and the trusted envelope.
    fn both_wires(state: &GameState) -> [(&'static str, serde_json::Value); 2] {
        use crate::types::game_state::PersistedGameState;
        [
            (
                "raw",
                serde_json::to_value(PersistedGameState::Raw(Box::new(state.clone())))
                    .expect("the raw wire serializes"),
            ),
            (
                "trusted",
                serde_json::to_value(PersistedGameState::capture(state.clone()))
                    .expect("the trusted envelope serializes"),
            ),
        ]
    }

    /// The serialized `GameState` inside a persisted wire (the trusted envelope
    /// nests it under `state`).
    fn wire_state(wire: &serde_json::Value) -> &serde_json::Value {
        wire.get("state").unwrap_or(wire)
    }

    fn wire_state_mut(wire: &mut serde_json::Value) -> &mut serde_json::Value {
        if wire.get("state").is_some() {
            wire.get_mut("state")
                .expect("the trusted envelope has an inner state")
        } else {
            wire
        }
    }

    /// The parked ChangeZone carrier in the serialized frame stack under `key`
    /// (`resolution_frames` on a versioned wire, `resolution_stack` on an
    /// unversioned raw payload).
    fn change_zone_carrier_mut<'a>(
        state: &'a mut serde_json::Value,
        key: &str,
    ) -> &'a mut serde_json::Value {
        state[key]["frames"]
            .as_array_mut()
            .expect("premise: the payload carries a frame stack")
            .iter_mut()
            .find(|frame| frame["type"] == "ChangeZone")
            .map(|frame| &mut frame["data"]["pending"])
            .expect("premise: a parked ChangeZone carrier")
    }

    /// Rewrites a current carrier into what the v1–v6 writer wrote: bare member
    /// ids, plus the carrier-level entry fields in `legacy` (`enter_tapped` as a
    /// bool, `enters_attacking` always present, the other entry fields only when
    /// non-default).
    fn legacy_change_zone_carrier(carrier: &mut serde_json::Value, legacy: &serde_json::Value) {
        carrier
            .as_object_mut()
            .expect("legacy carrier is an object")
            .remove("performed_by");
        let ids = carrier["remaining"]
            .as_array()
            .expect("premise: the carrier lists its members")
            .iter()
            .map(|member| member["object_id"].clone())
            .collect::<Vec<_>>();
        carrier["remaining"] = serde_json::Value::Array(ids);
        for (key, value) in legacy.as_object().expect("legacy fields are an object") {
            carrier[key.as_str()] = value.clone();
        }
    }

    /// Projects a current persisted wire onto the wire a v`version` writer
    /// produced for the same pause: the carrier in its legacy shape, the
    /// declared version, and for v1 the carrier at the top-level
    /// `pending_change_zone_iteration` slot with no typed frame stack.
    fn downgrade_change_zone_carrier(
        wire: &serde_json::Value,
        version: u64,
        legacy: &serde_json::Value,
    ) -> serde_json::Value {
        let mut wire = wire.clone();
        {
            let state = wire_state_mut(&mut wire);
            legacy_change_zone_carrier(change_zone_carrier_mut(state, "resolution_frames"), legacy);
            state["resolution_state_version"] = serde_json::Value::from(version);
            if version == 1 {
                let object = state.as_object_mut().expect("the state is an object");
                let frames = object
                    .remove("resolution_frames")
                    .expect("premise: a typed frame stack");
                let carrier = frames["frames"]
                    .as_array()
                    .expect("premise: frames")
                    .iter()
                    .find(|frame| frame["type"] == "ChangeZone")
                    .map(|frame| frame["data"]["pending"].clone())
                    .expect("premise: a parked ChangeZone carrier");
                object.insert("pending_change_zone_iteration".to_string(), carrier);
            }
        }
        wire
    }

    /// Typed save-layout fixture, not a printed support claim. The nearest
    /// printed mass return is Brilliant Restoration: "Return all artifact and
    /// enchantment cards from your graveyard to the battlefield." This fixture
    /// adds the existing synthetic replacement pause to expose saved members.
    #[test]
    fn legacy_v11_parked_change_zone_restores_its_actor_and_resumes() {
        let (paused, shock, relic, orni) = paused_mass_return(|_| {}, true);
        for (label, mut wire) in both_wires(&paused) {
            let state = wire_state_mut(&mut wire);
            state["resolution_state_version"] = serde_json::Value::from(11_u64);
            change_zone_carrier_mut(state, "resolution_frames")
                .as_object_mut()
                .expect("the legacy carrier is an object")
                .remove("performed_by");
            let mut restored = restore_persisted(wire)
                .unwrap_or_else(|error| panic!("{label}: v11 actor restore: {error}"));
            let pending = parked_change_zone_iteration(&restored)
                .expect("the restored save still owns its interrupted members");
            assert_eq!(pending.performed_by, PlayerId(0));
            apply_as_current(&mut restored, GameAction::ChooseReplacement { index: 1 })
                .expect("the restored game accepts the actual replacement answer");
            for card in [shock, relic, orni] {
                assert_eq!(restored.objects[&card].zone, Zone::Battlefield);
            }
            assert!(parked_change_zone_iteration(&restored).is_none());
        }
    }

    #[test]
    fn current_parked_change_zone_without_actor_is_not_migrated() {
        let (paused, ..) = paused_mass_return(|_| {}, true);
        for (label, mut current) in both_wires(&paused) {
            restore_persisted(current.clone())
                .unwrap_or_else(|error| panic!("{label}: current save reach guard: {error}"));
            change_zone_carrier_mut(wire_state_mut(&mut current), "resolution_frames")
                .as_object_mut()
                .expect("the current carrier is an object")
                .remove("performed_by");
            let error = restore_persisted(current)
                .expect_err("a current save must provide its actor, not use historical migration");
            assert!(error.contains("performed_by"), "{label}: {error}");
        }
    }

    /// CR 603.6a + CR 614.12 (persisted-version boundary): a v1–v6 save paused
    /// inside a multi-object ChangeZone wrote bare member ids with carrier-level
    /// entry modifications. With no gate, every member's pre-event entry is
    /// exactly those carrier fields (as `resolve_change_zone_member_entry`
    /// resolves them and the old drain applied them), so the reader migrates it
    /// and the restored game equals the current-wire restore of the same pause,
    /// through both the raw and the trusted envelope. The current writer declares
    /// `RESOLUTION_STATE_WIRE_VERSION` and round-trips the member records.
    /// REVERT: removing the `migrate_legacy_change_zone_member_entries` call in
    /// `ResolutionStateWire::from_value` makes every v2–v6 row fail, and removing
    /// the v1 reader arm's `migrate_legacy_change_zone_carrier` call makes the v1
    /// rows fail, each with serde `invalid type: integer`; keeping the writer at 6 makes the migration read
    /// the current member records as bare ids and the current round-trip fails.
    #[test]
    fn legacy_ungated_parked_change_zone_migrates_through_both_readers() {
        use crate::types::resolution::RESOLUTION_STATE_WIRE_VERSION;
        use crate::types::zones::EtbTapState;

        let (mut paused, shock, relic, orni) =
            paused_mass_return(attacking_with_two_counters, true);
        // Labelled synthetic: with Tapped on the move itself the shock decline is
        // moot and no pause occurs, so Tapped is set on the parked members. This
        // models an ungated v6 carrier written with `enter_tapped: true`.
        let mut pending = parked_change_zone_iteration(&paused)
            .cloned()
            .expect("premise: a parked carrier");
        for member in &mut pending.remaining {
            member.enter_tapped = EtbTapState::Tapped;
        }
        paused.replace_active_change_zone_iteration(pending);
        let member = |object_id| ChangeZoneMemberEntry {
            object_id,
            enter_with_counters: vec![(CounterType::Plus1Plus1, 2)],
            enter_tapped: EtbTapState::Tapped,
            enters_attacking: true,
        };
        let expected_members = vec![member(relic), member(orni)];
        let legacy = serde_json::json!({
            "enter_tapped": true,
            "enters_attacking": true,
            "enter_with_counters": [["P1P1", 2]],
        });

        let mut post_decline = None;
        for (label, current) in both_wires(&paused) {
            let state = wire_state(&current);
            assert_eq!(
                state["resolution_state_version"],
                serde_json::Value::from(RESOLUTION_STATE_WIRE_VERSION),
                "{label}: the current writer declares the current version"
            );
            let carrier = state["resolution_frames"]["frames"]
                .as_array()
                .and_then(|frames| frames.iter().find(|frame| frame["type"] == "ChangeZone"))
                .map(|frame| &frame["data"]["pending"])
                .expect("premise: a parked carrier");
            assert!(
                carrier["remaining"]
                    .as_array()
                    .is_some_and(|members| !members.is_empty()
                        && members.iter().all(serde_json::Value::is_object)),
                "{label}: the current carrier writes member records"
            );

            let expected = restore_persisted(current.clone())
                .unwrap_or_else(|error| panic!("{label}: current round-trip: {error}"));
            assert_eq!(
                parked_change_zone_iteration(&expected).map(|pending| pending.remaining.clone()),
                Some(expected_members.clone()),
                "{label}: the current round-trip keeps each member's entry"
            );

            for version in 1..=6 {
                let migrated =
                    restore_persisted(downgrade_change_zone_carrier(&current, version, &legacy))
                        .unwrap_or_else(|error| {
                            panic!("{label} v{version}: legacy restore: {error}")
                        });
                assert_eq!(
                    migrated, expected,
                    "{label} v{version}: the migrated save equals the current restore"
                );
                if version != 1 && version != 6 {
                    continue;
                }
                let mut resumed = migrated;
                apply_as_current(&mut resumed, GameAction::ChooseReplacement { index: 1 })
                    .expect("decline the shock payment");
                assert_eq!(resumed.objects[&shock].zone, Zone::Battlefield);
                assert!(
                    resumed.objects[&shock].tapped,
                    "reach ({label} v{version}): the declined shock enters tapped"
                );
                for id in [relic, orni] {
                    assert_eq!(resumed.objects[&id].zone, Zone::Battlefield);
                    assert!(
                        resumed.objects[&id].tapped,
                        "{label} v{version}: the migrated member enters tapped"
                    );
                    assert_eq!(
                        plus_one_counters(&resumed, id),
                        2,
                        "{label} v{version}: the migrated member enters with its counters"
                    );
                }
                assert!(
                    parked_change_zone_iteration(&resumed).is_none(),
                    "{label} v{version}: the drained iteration retires its frame"
                );
                if version == 6 {
                    post_decline = Some(resumed);
                }
            }
        }

        // Unaffected old state: with no parked carrier, a v6 declaration restores
        // exactly as the current one does.
        let post_decline = post_decline.expect("the v6 row resumed");
        for (label, current) in both_wires(&post_decline) {
            let mut old = current.clone();
            wire_state_mut(&mut old)["resolution_state_version"] = serde_json::Value::from(6_u64);
            assert_eq!(
                restore_persisted(old)
                    .unwrap_or_else(|error| panic!("{label}: v6 restore: {error}")),
                restore_persisted(current)
                    .unwrap_or_else(|error| panic!("{label}: current restore: {error}")),
                "{label}: a v6 save with no parked carrier restores unchanged"
            );
        }
    }

    /// CR 603.6a + CR 614.12 (persisted-version boundary): when a v1–v6
    /// carrier's unprocessed members' entries depend on a gate (conditional
    /// counters, or a tapped/attacking rider gate), each member's entry is a
    /// verdict against the board before the event's first member moved, which
    /// the save does not hold. Both readers refuse it with the exact
    /// `LEGACY_GATED_CHANGE_ZONE_ENTRY_RESTORE_ERROR`; the same row without the
    /// gate key restores (reach). A gate over default riders cannot change any
    /// member, and gate fields on an empty `remaining` drove no member, so both
    /// migrate and equal the current restore.
    /// REVERT: without `entry_depends_on_gate` the refused rows migrate (Ok);
    /// without the migration the error is the serde message, not the constant;
    /// dropping the rider-default clause of `entry_depends_on_gate` refuses the
    /// inert-gate row.
    #[test]
    fn legacy_gated_parked_change_zone_refuses_with_the_exact_diagnostic() {
        use crate::types::resolution::LEGACY_GATED_CHANGE_ZONE_ENTRY_RESTORE_ERROR;

        let creature =
            serde_json::to_value(typed(TypeFilter::Creature)).expect("gate filter serializes");
        let conditional = serde_json::json!([[
            creature,
            "P1P1",
            serde_json::to_value(QuantityExpr::Fixed { value: 1 }).expect("quantity serializes"),
        ]]);
        let refused_rows = [
            (
                "conditional counters",
                serde_json::json!({
                    "enters_attacking": false,
                    "conditional_enter_with_counters": conditional,
                }),
                "conditional_enter_with_counters",
            ),
            (
                "tapped rider gate",
                serde_json::json!({
                    "enters_attacking": false,
                    "enter_tapped": true,
                    "enters_modified_if": creature,
                }),
                "enters_modified_if",
            ),
            (
                "attacking rider gate",
                serde_json::json!({
                    "enters_attacking": true,
                    "enters_modified_if": creature,
                }),
                "enters_modified_if",
            ),
        ];
        let inert_gate = serde_json::json!({
            "enters_attacking": false,
            "enters_modified_if": creature,
        });

        let (paused, ..) = paused_mass_return(|_| {}, true);
        assert!(
            parked_change_zone_iteration(&paused)
                .is_some_and(|pending| !pending.remaining.is_empty()),
            "premise: the carrier has unprocessed members"
        );
        for (label, current) in both_wires(&paused) {
            let expected = restore_persisted(current.clone())
                .unwrap_or_else(|error| panic!("{label}: current round-trip: {error}"));
            for version in [1, 3, 6] {
                for (row, legacy, gate_key) in &refused_rows {
                    let error =
                        restore_persisted(downgrade_change_zone_carrier(&current, version, legacy))
                            .expect_err("a gated legacy carrier must be refused");
                    assert_eq!(
                        error, LEGACY_GATED_CHANGE_ZONE_ENTRY_RESTORE_ERROR,
                        "{label} v{version} {row}: the exact diagnostic"
                    );
                    assert!(error.starts_with("RESTORE_INCOMPATIBLE_GATED_CHANGE_ZONE_ENTRY:"));

                    let mut ungated = legacy.clone();
                    ungated
                        .as_object_mut()
                        .expect("legacy fields are an object")
                        .remove(*gate_key);
                    restore_persisted(downgrade_change_zone_carrier(&current, version, &ungated))
                        .unwrap_or_else(|error| {
                            panic!("reach ({label} v{version} {row}): ungated restores: {error}")
                        });
                }
                let inert = restore_persisted(downgrade_change_zone_carrier(
                    &current,
                    version,
                    &inert_gate,
                ))
                .unwrap_or_else(|error| panic!("{label} v{version}: inert gate: {error}"));
                assert_eq!(
                    inert, expected,
                    "{label} v{version}: a gate over default riders migrates exactly"
                );
            }
        }

        // Gate fields on an empty `remaining` drove no member.
        let (drained, ..) = paused_mass_return(|_| {}, false);
        assert!(
            parked_change_zone_iteration(&drained)
                .is_some_and(|pending| pending.remaining.is_empty()),
            "premise: the shock is the last member, so nothing remains"
        );
        let every_gate = serde_json::json!({
            "enters_attacking": false,
            "conditional_enter_with_counters": conditional,
            "enters_modified_if": creature,
            "enter_tapped": true,
        });
        for (label, current) in both_wires(&drained) {
            let expected = restore_persisted(current.clone())
                .unwrap_or_else(|error| panic!("{label}: current round-trip: {error}"));
            for version in [1, 6] {
                let migrated = restore_persisted(downgrade_change_zone_carrier(
                    &current,
                    version,
                    &every_gate,
                ))
                .unwrap_or_else(|error| panic!("{label} v{version}: empty remaining: {error}"));
                assert_eq!(
                    migrated, expected,
                    "{label} v{version}: gate fields with nothing remaining are dropped"
                );
            }
        }
    }

    /// CR 603.6a + CR 614.12 (unversioned raw ingress): a derived `GameState`
    /// payload (phase-ai saved state, a bare-object WASM restore) has no
    /// declared version. A current writer's member records date it to
    /// resolution wire version 7 (the version that introduced them; later
    /// versions decode through the same reader), so it decodes directly; a legacy
    /// bare-id payload is still read as v3 and migrated, or refused when gated.
    /// REVERT: removing the member-record inference in
    /// `declare_raw_resolution_wire` declares v3, the migration rejects the
    /// member records, and the current unversioned restore fails.
    #[test]
    fn unversioned_raw_parked_change_zone_declares_its_member_shape() {
        use crate::types::resolution::{
            declare_raw_resolution_wire, LEGACY_GATED_CHANGE_ZONE_ENTRY_RESTORE_ERROR,
        };

        let (paused, ..) = paused_mass_return(attacking_with_two_counters, true);
        let paused_remaining =
            parked_change_zone_iteration(&paused).map(|pending| pending.remaining.clone());
        assert!(
            paused_remaining
                .as_ref()
                .is_some_and(|remaining| !remaining.is_empty()),
            "premise: the carrier has unprocessed members"
        );
        let raw = serde_json::to_value(&paused).expect("derived state serializes");
        assert!(
            raw.get("resolution_state_version").is_none() && raw.get("resolution_stack").is_some(),
            "premise: an unversioned derived payload carrying the frame stack"
        );
        let declared_version = |payload: &serde_json::Value| {
            let mut payload = payload.clone();
            declare_raw_resolution_wire(&mut payload).expect("the payload declares a version");
            payload["resolution_state_version"].clone()
        };

        assert_eq!(
            declared_version(&raw),
            serde_json::Value::from(7),
            "member records date the payload to the version that introduced them"
        );
        let restored = restore_persisted(raw.clone())
            .unwrap_or_else(|error| panic!("current unversioned restore: {error}"));
        assert_eq!(
            parked_change_zone_iteration(&restored).map(|pending| pending.remaining.clone()),
            paused_remaining
        );

        let mut legacy = raw.clone();
        legacy_change_zone_carrier(
            change_zone_carrier_mut(&mut legacy, "resolution_stack"),
            &serde_json::json!({
                "enters_attacking": true,
                "enter_with_counters": [["P1P1", 2]],
            }),
        );
        // `LEGACY_RESULT_OWNERSHIP_RESOLUTION_STATE_WIRE_VERSION`: a bare-id
        // typed stack with no draw `delivery_owner`.
        assert_eq!(declared_version(&legacy), serde_json::Value::from(3_u64));
        let migrated = restore_persisted(legacy.clone())
            .unwrap_or_else(|error| panic!("legacy unversioned restore: {error}"));
        assert_eq!(
            parked_change_zone_iteration(&migrated).map(|pending| pending.remaining.clone()),
            paused_remaining,
            "the legacy bare-id payload migrates to the same member entries"
        );

        let mut gated = legacy;
        change_zone_carrier_mut(&mut gated, "resolution_stack")
            ["conditional_enter_with_counters"] = serde_json::json!([[
            serde_json::to_value(typed(TypeFilter::Creature)).expect("gate filter serializes"),
            "P1P1",
            serde_json::to_value(QuantityExpr::Fixed { value: 1 }).expect("quantity serializes"),
        ]]);
        assert_eq!(
            restore_persisted(gated).expect_err("a gated legacy payload must be refused"),
            LEGACY_GATED_CHANGE_ZONE_ENTRY_RESTORE_ERROR
        );
    }

    /// CR 614.12 (V-P7): the `enters_modified_if` gate reads the projected
    /// entrant. Under Enchanted Evening a plain creature card in hand would be an
    /// enchantment on the battlefield, so the tapped/attacking riders apply.
    /// Without Enchanted Evening, or for a non-battlefield destination, the gate
    /// reads the card as it is and suppresses them. Reverting the projection
    /// flips the Enchanted Evening arm to `(Unspecified, false)`.
    #[test]
    fn effective_enter_mods_reads_projected_types() {
        for with_evening in [true, false] {
            let mut scenario = crate::game::scenario::GameScenario::new();
            if with_evening {
                scenario.add_enchantment_from_oracle(
                    PlayerId(0),
                    "Enchanted Evening",
                    ENCHANTED_EVENING,
                );
            }
            let mut runner = scenario.build();
            let state = runner.state_mut();
            let card = create_object(
                state,
                CardId(1),
                PlayerId(0),
                "Bear".to_string(),
                Zone::Hand,
            );
            {
                let obj = state.objects.get_mut(&card).unwrap();
                obj.card_types.core_types.push(CoreType::Creature);
                obj.base_card_types = obj.card_types.clone();
            }
            let gate = typed(TypeFilter::Enchantment);
            let to = |destination| EntryGateContext {
                destination,
                controller_override: None,
                enter_transformed: false,
            };
            let expected = if with_evening {
                (crate::types::zones::EtbTapState::Tapped, true)
            } else {
                (crate::types::zones::EtbTapState::Unspecified, false)
            };
            assert_eq!(
                effective_enter_mods(
                    state,
                    card,
                    to(Zone::Battlefield),
                    ObjectId(100),
                    crate::types::zones::EtbTapState::Tapped,
                    true,
                    Some(&gate),
                ),
                expected,
                "evening={with_evening}: battlefield entry reads the projected types"
            );
            assert_eq!(
                effective_enter_mods(
                    state,
                    card,
                    to(Zone::Graveyard),
                    ObjectId(100),
                    crate::types::zones::EtbTapState::Tapped,
                    true,
                    Some(&gate),
                ),
                (crate::types::zones::EtbTapState::Unspecified, false),
                "evening={with_evening}: a non-battlefield destination reads the card as it is"
            );
        }
    }

    /// CR 614.12 + CR 508.4 (V-P7b, production path): drive `resolve` through
    /// both `effective_enter_mods` call-site families. Arm 1 is the
    /// `EffectZoneChoice` resume (`resolve_change_zone_member_entries`, the
    /// handler-built entry context); arm 2 is the single-eligible auto-pick branch
    /// (the locally built entry context). Under Enchanted Evening the plain
    /// creature card would be an enchantment on the battlefield, so it enters
    /// tapped and attacking; without it, it enters normally. A call site that
    /// passed the wrong destination or skipped the projection fails the
    /// Enchanted Evening arm.
    #[test]
    fn enters_modified_if_reads_projection_through_resolve() {
        for choice_resume in [true, false] {
            for with_evening in [true, false] {
                let mut scenario = crate::game::scenario::GameScenario::new();
                if with_evening {
                    scenario.add_enchantment_from_oracle(
                        PlayerId(0),
                        "Enchanted Evening",
                        ENCHANTED_EVENING,
                    );
                }
                let mut runner = scenario.build();
                let state = runner.state_mut();
                // CR 508.4: the attacking rider is observable only with live combat.
                state.combat = Some(crate::game::combat::CombatState::default());
                let card = create_object(
                    state,
                    CardId(1),
                    PlayerId(0),
                    "Bear".to_string(),
                    Zone::Hand,
                );
                {
                    let obj = state.objects.get_mut(&card).unwrap();
                    obj.card_types.core_types.push(CoreType::Creature);
                    obj.base_card_types = obj.card_types.clone();
                }
                let mut ability = ResolvedAbility::new(
                    Effect::ChangeZone {
                        actor: crate::types::ability::LibraryInstructionActor::Controller,
                        library_shuffle: Default::default(),
                        origin: Some(Zone::Hand),
                        destination: Zone::Battlefield,
                        target: TargetFilter::Typed(TypedFilter {
                            type_filters: vec![TypeFilter::Creature],
                            controller: Some(ControllerRef::You),
                            properties: vec![FilterProp::InZone { zone: Zone::Hand }],
                        }),
                        owner_library: false,
                        enter_transformed: false,
                        enters_under: None,
                        enter_tapped: crate::types::zones::EtbTapState::Tapped,
                        enters_attacking: true,
                        up_to: choice_resume,
                        enter_with_counters: vec![],
                        conditional_enter_with_counters: vec![],
                        face_down_profile: None,
                        enters_modified_if: Some(typed(TypeFilter::Enchantment)),
                    },
                    vec![],
                    ObjectId(100),
                    PlayerId(0),
                );
                if choice_resume {
                    ability.multi_target = Some(MultiTargetSpec::unlimited(0));
                }
                ability.target_choice_timing =
                    crate::types::ability::TargetChoiceTiming::Resolution;
                let mut events = Vec::new();
                resolve(state, &ability, &mut events).unwrap();
                if choice_resume {
                    assert!(
                        matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }),
                        "arm 1 must reach the EffectZoneChoice pause"
                    );
                    apply_as_current(state, GameAction::SelectCards { cards: vec![card] }).unwrap();
                } else {
                    assert!(
                        !matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }),
                        "arm 2 must auto-pick the single eligible card"
                    );
                }
                assert!(
                    state.battlefield.contains(&card),
                    "resume={choice_resume} evening={with_evening}: the card must enter"
                );
                assert_eq!(
                    state.objects[&card].tapped, with_evening,
                    "resume={choice_resume} evening={with_evening}: tapped rider reads the projection"
                );
                let attacking = state
                    .combat
                    .as_ref()
                    .is_some_and(|c| c.attackers.iter().any(|a| a.object_id == card));
                assert_eq!(
                    attacking, with_evening,
                    "resume={choice_resume} evening={with_evening}: attacking rider reads the projection"
                );
            }
        }
    }

    /// CR 601.2c + CR 115.1d (Ill-Gotten Gains class, issue #5784): drives the
    /// FULL at-resolution round trip for a bounded, non-targeted
    /// graveyard-to-hand return — not just that the parsed clause carries a
    /// `multi_target`, but that it survives into a real `EffectZoneChoice`
    /// pause with the correct cardinality AND that submitting a PARTIAL
    /// choice (fewer than the eligible cards, within the bound) moves only
    /// the chosen cards, leaving the rest in the graveyard. The existing
    /// `targeted_up_to_two_graveyard_bounce_moves_chosen_creature` sibling
    /// (`game::effects::bounce`) bypasses this picker entirely by injecting a
    /// pre-resolved `TargetRef` directly; this test is the missing
    /// non-targeted counterpart, using the real parser output (not a
    /// hand-built `Effect::ChangeZone`) end to end.
    #[test]
    fn ill_gotten_gains_return_clause_resolves_partial_choice_through_effect_zone_choice() {
        use crate::parser::parse_oracle_text;

        let parsed = parse_oracle_text(
            "Exile Ill-Gotten Gains. Each player discards their hand, then returns up to three cards from their graveyard to their hand.",
            "Ill-Gotten Gains",
            &[],
            &["Sorcery".to_string()],
            &[],
        );
        let return_clause = parsed.abilities[0]
            .sub_ability
            .as_ref()
            .expect("discard sub-ability")
            .sub_ability
            .as_ref()
            .expect("return sub-ability");
        assert_eq!(
            return_clause.target_choice_timing,
            TargetChoiceTiming::Resolution,
            "a non-targeted 'returns up to N cards ...' clause must resolve as a \
             resolution-time choice, not stack-time targeting, got {:?}",
            return_clause.target_choice_timing
        );
        assert_eq!(
            return_clause.multi_target,
            Some(MultiTargetSpec::up_to(QuantityExpr::Fixed { value: 3 })),
            "the 'up to three' count must survive parsed-chain construction, got {:?}",
            return_clause.multi_target
        );

        // Four eligible cards in the graveyard — more than the bound of three,
        // so a genuine sub-maximal choice is possible (not just "take all").
        let mut state = GameState::new_two_player(42);
        let cards: Vec<ObjectId> = (1..=4)
            .map(|n| {
                create_object(
                    &mut state,
                    CardId(n),
                    PlayerId(0),
                    format!("Graveyard Card {n}"),
                    Zone::Graveyard,
                )
            })
            .collect();

        let mut ability = ResolvedAbility::new(
            return_clause.effect.as_ref().clone(),
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.multi_target = return_clause.multi_target.clone();
        ability.target_choice_timing = return_clause.target_choice_timing;
        // CR 115.10: the target filter is owner-scoped via `ControllerRef::
        // ScopedPlayer` ("each player ... their graveyard"). This clause is
        // being resolved standalone (outside the "each player" iteration
        // wrapper that would normally set this per-iteration), so pin it
        // explicitly to the acting player rather than relying on a fallback.
        ability.scoped_player = Some(PlayerId(0));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let (offered, count, min_count) = match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                min_count,
                zone: Zone::Graveyard,
                destination: Some(Zone::Hand),
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                (cards.clone(), *count, *min_count)
            }
            other => panic!("expected a graveyard-to-hand EffectZoneChoice, got {other:?}"),
        };
        assert_eq!(
            min_count, 0,
            "\"up to\" must allow choosing fewer than the bound"
        );
        assert_eq!(count, 3, "the bound must be exactly three, not unbounded");
        for card in &cards {
            assert!(
                offered.contains(card),
                "all four eligible graveyard cards must be offered, missing {card:?}"
            );
        }

        // Choose two of the four — a genuine partial selection, both within
        // the bound (<=3) and below the number of eligible cards (<4).
        let chosen = vec![cards[0], cards[1]];
        let unchosen = [cards[2], cards[3]];
        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: chosen.clone(),
            },
        )
        .unwrap();

        for card in &chosen {
            assert!(
                state.players[0].hand.contains(card),
                "chosen card {card:?} must move to hand"
            );
            assert!(
                !state.players[0].graveyard.contains(card),
                "chosen card {card:?} must leave the graveyard"
            );
        }
        for card in &unchosen {
            assert!(
                state.players[0].graveyard.contains(card),
                "unchosen card {card:?} must remain in the graveyard"
            );
            assert!(
                !state.players[0].hand.contains(card),
                "unchosen card {card:?} must not move"
            );
        }
    }

    /// CR 608.2c: Liliana, the Necromancer's -7 chooses up to two creature
    /// cards from graveyards while the ability resolves. Its real parser output
    /// has no fixed origin, but the singleton graveyard constraint is `InZone`,
    /// so the resolver must offer creature cards from either player's graveyard
    /// and exclude battlefield and noncreature decoys.
    #[test]
    fn liliana_the_necromancer_minus_seven_resolves_graveyard_choice() {
        use crate::parser::parse_oracle_text;

        let parsed = parse_oracle_text(
            "[+1]: Target player loses 2 life.\n\
             [−1]: Return target creature card from your graveyard to your hand.\n\
             [−7]: Destroy up to two target creatures. Put up to two creature cards from graveyards onto the battlefield under your control.",
            "Liliana, the Necromancer",
            &[],
            &["Planeswalker".to_string()],
            &["Liliana".to_string()],
        );
        let put_clause = parsed.abilities[2]
            .sub_ability
            .as_ref()
            .expect("Liliana's -7 must retain its graveyard-return clause");
        assert_eq!(
            put_clause.target_choice_timing,
            TargetChoiceTiming::Resolution
        );
        assert_eq!(
            put_clause.multi_target,
            Some(MultiTargetSpec::up_to(QuantityExpr::Fixed { value: 2 }))
        );
        let Effect::ChangeZone {
            origin,
            destination,
            target,
            ..
        } = put_clause.effect.as_ref()
        else {
            panic!("Liliana's -7 return clause must be ChangeZone");
        };
        assert_eq!(*origin, None);
        assert_eq!(*destination, Zone::Battlefield);
        assert_eq!(target.extract_zones(), vec![Zone::Graveyard]);
        assert_eq!(target.extract_in_zone(), Some(Zone::Graveyard));
        assert!(matches!(
            target,
            TargetFilter::Typed(TypedFilter { properties, .. })
                if properties.contains(&FilterProp::InZone { zone: Zone::Graveyard })
        ));

        let mut scenario = crate::game::scenario::GameScenario::new();
        let graveyard_creatures = [
            scenario
                .add_creature_to_graveyard(PlayerId(0), "Graveyard Creature A", 2, 2)
                .id(),
            scenario
                .add_creature_to_graveyard(PlayerId(0), "Graveyard Creature B", 2, 2)
                .id(),
            scenario
                .add_creature_to_graveyard(PlayerId(1), "Graveyard Creature C", 2, 2)
                .id(),
        ];
        let graveyard_noncreature = scenario
            .add_spell_to_graveyard(PlayerId(0), "Graveyard Instant", true)
            .id();
        let battlefield_creature = scenario
            .add_creature(PlayerId(1), "Battlefield Creature", 2, 2)
            .id();
        let mut state = scenario.state;

        let ability = crate::game::ability_utils::build_resolved_from_def(
            put_clause,
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let offered = match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                min_count,
                zone: Zone::Graveyard,
                destination: Some(Zone::Battlefield),
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 2);
                assert_eq!(*min_count, 0);
                cards.clone()
            }
            other => panic!("expected Liliana's graveyard EffectZoneChoice, got {other:?}"),
        };
        assert_eq!(offered.len(), 3);
        assert!(graveyard_creatures.iter().all(|id| offered.contains(id)));
        assert!(!offered.contains(&graveyard_noncreature));
        assert!(!offered.contains(&battlefield_creature));

        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![graveyard_creatures[0], graveyard_creatures[2]],
            },
        )
        .unwrap();
        assert_eq!(
            state.objects[&graveyard_creatures[0]].zone,
            Zone::Battlefield
        );
        assert_eq!(
            state.objects[&graveyard_creatures[2]].zone,
            Zone::Battlefield
        );
        assert_eq!(state.objects[&graveyard_creatures[1]].zone, Zone::Graveyard);
        assert_eq!(state.objects[&graveyard_noncreature].zone, Zone::Graveyard);
        assert_eq!(state.objects[&battlefield_creature].zone, Zone::Battlefield);
    }

    #[test]
    fn change_zone_resolves_triggering_source_from_zone_change_event() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Earthbent Land".to_string(),
            Zone::Graveyard,
        );
        state.objects.get_mut(&obj_id).unwrap().controller = PlayerId(1);
        state.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: obj_id,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(ZoneChangeRecord::test_minimal(
                obj_id,
                Some(Zone::Battlefield),
                Zone::Graveyard,
            )),
        });
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Battlefield,
                target: TargetFilter::TriggeringSource,
                owner_library: false,
                enter_transformed: false,
                enters_under: Some(ControllerRef::You),
                enter_tapped: crate::types::zones::EtbTapState::Tapped,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.battlefield.contains(&obj_id));
        assert!(!state.players[1].graveyard.contains(&obj_id));
        let obj = state.objects.get(&obj_id).unwrap();
        assert!(obj.tapped);
        assert_eq!(obj.controller, PlayerId(0));
    }

    /// CR 122.1 + CR 614.1c — `Effect::ChangeZone.enter_with_counters` drives
    /// counter placement during the move. For a non-battlefield destination
    /// (Exile, Darigaaz / Draugr / Rayami class), counters are stamped via
    /// `apply_etb_counters` on the object after the zone change completes.
    #[test]
    fn change_zone_enter_with_counters_stamps_counters_on_exile_destination() {
        use crate::types::ability::QuantityExpr;
        use crate::types::counter::CounterType;
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card".to_string(),
            Zone::Battlefield,
        );
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Battlefield),
                destination: Zone::Exile,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![(
                    CounterType::Generic("egg".to_string()),
                    QuantityExpr::Fixed { value: 3 },
                )],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        // Object moved to exile and got 3 egg counters.
        assert!(state.exile.contains(&obj_id));
        let obj = state
            .objects
            .get(&obj_id)
            .expect("object should still exist post-exile");
        let egg = obj
            .counters(Reader::Outside)
            .get(&CounterType::Generic("egg".to_string()))
            .copied()
            .unwrap_or(0);
        assert_eq!(egg, 3, "expected 3 egg counters, got {egg}");
    }

    #[test]
    fn move_to_exile() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card".to_string(),
            Zone::Battlefield,
        );
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Battlefield),
                destination: Zone::Exile,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.exile.contains(&obj_id));
    }

    #[test]
    fn exile_return_with_until_host_leaves_records_link() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Exiled Creature".to_string(),
            Zone::Battlefield,
        );
        let source_id = ObjectId(100);
        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Battlefield),
                destination: Zone::Exile,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(target_id)],
            source_id,
            PlayerId(0),
        );
        ability.duration = Some(crate::types::ability::Duration::UntilHostLeavesPlay);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.exile.contains(&target_id));
        assert_eq!(state.exile_links.len(), 1);
        assert_eq!(state.exile_links[0].exiled_id, target_id);
        assert_eq!(state.exile_links[0].source_id, source_id);
        assert_eq!(
            state.exile_links[0].kind,
            ExileLinkKind::UntilSourceLeaves {
                return_zone: Zone::Battlefield,
            }
        );
    }

    #[test]
    fn exile_without_linked_exile_consumer_does_not_track_by_source() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Exiled Creature".to_string(),
            Zone::Battlefield,
        );
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Battlefield),
                destination: Zone::Exile,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(target_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.exile.contains(&target_id));
        assert!(state.exile_links.is_empty());
    }

    #[test]
    fn exile_with_linked_exile_consumer_tracks_by_source() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Exiled Creature".to_string(),
            Zone::Battlefield,
        );
        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Battlefield),
                destination: Zone::Exile,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(target_id)],
            ObjectId(100),
            PlayerId(0),
        );
        ability.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::Token {
                attack_requirement: None,
                enters_blocking: None,
                name: "Illusion".to_string(),
                power: PtValue::Quantity(QuantityExpr::Ref {
                    qty: QuantityRef::CardsExiledBySource {
                        card_types: Vec::new(),
                    },
                }),
                toughness: PtValue::Quantity(QuantityExpr::Ref {
                    qty: QuantityRef::CardsExiledBySource {
                        card_types: Vec::new(),
                    },
                }),
                types: vec!["Creature".to_string(), "Illusion".to_string()],
                colors: vec![],
                keywords: vec![],
                tapped: false,
                count: QuantityExpr::Fixed { value: 1 },
                owner: TargetFilter::Controller,
                attach_to: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                supertypes: vec![],
                static_abilities: vec![],
                enter_with_counters: vec![],
                additional_members: Vec::new(),
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )));
        ability.player_scope = Some(PlayerFilter::OwnersOfCardsExiledBySource);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.exile.contains(&target_id));
        assert_eq!(state.exile_links.len(), 1);
        assert_eq!(state.exile_links[0].exiled_id, target_id);
        assert_eq!(state.exile_links[0].source_id, ObjectId(100));
        assert_eq!(state.exile_links[0].kind, ExileLinkKind::TrackedBySource);
    }

    #[test]
    fn auto_shuffle_after_library_destination() {
        // CR 701.24a: Moving an object to a library should shuffle that library afterward.
        let mut state = GameState::new_two_player(42);
        // Add some cards to player 0's library so we can detect shuffle
        for i in 0..5 {
            create_object(
                &mut state,
                CardId(i + 10),
                PlayerId(0),
                format!("Lib Card {}", i),
                Zone::Library,
            );
        }
        let lib_before = state.players[0].library.clone();

        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Battlefield),
                destination: Zone::Library,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Object should be in library
        assert!(state.players[0].library.contains(&obj_id));
        // Library should have been shuffled — at minimum the order may have changed
        // (with enough cards, the probability of identical order is negligible)
        // We verify that shuffle was called by checking the library contains the object
        // and has the right size
        assert_eq!(state.players[0].library.len(), lib_before.len() + 1);
    }

    #[test]
    fn owner_library_routes_to_owners_library() {
        // CR 400.7: owner_library=true should route to the object's owner's library
        let mut state = GameState::new_two_player(42);
        // Create a creature owned by player 1 but currently controlled by player 0
        // (simulating a stolen creature)
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1), // owned by player 1
            "Stolen Creature".to_string(),
            Zone::Battlefield,
        );

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Battlefield),
                destination: Zone::Library,
                target: TargetFilter::Any,
                owner_library: true,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0), // controller is player 0
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Object should be in player 1's library (owner), not player 0's
        assert!(
            state.players[1].library.contains(&obj_id),
            "should be in owner's library (player 1)"
        );
        assert!(
            !state.players[0].library.contains(&obj_id),
            "should NOT be in controller's library (player 0)"
        );
    }

    #[test]
    fn self_ref_change_zone_processes_source() {
        // SelfRef target on ChangeZone should process the source object
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Self Card".to_string(),
            Zone::Battlefield,
        );

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Battlefield),
                destination: Zone::Library,
                target: TargetFilter::SelfRef,
                owner_library: true,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![], // empty targets — SelfRef means source_id
            source_id,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Source should have moved to library
        assert!(
            state.players[0].library.contains(&source_id),
            "SelfRef source should be in library"
        );
        assert!(
            !state.battlefield.contains(&source_id),
            "SelfRef source should no longer be on battlefield"
        );
    }

    /// CR 603.6a + CR 400.7: An ability-effect-driven battlefield entry through
    /// `execute_zone_move` stamps `entered_via_ability_source` with the resolving
    /// ability's source. Building-block coverage for the Kodama anti-recursion
    /// provenance field — independent of any single card.
    #[test]
    fn ability_driven_entry_records_placing_source() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Placer".to_string(),
            Zone::Battlefield,
        );
        let moved = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Placed Card".to_string(),
            Zone::Hand,
        );
        let mut events = Vec::new();

        let result = execute_zone_move(
            &mut state,
            moved,
            Zone::Hand,
            Zone::Battlefield,
            source_id,
            None,
            false,
            crate::types::zones::EtbTapState::Unspecified,
            false,
            None,
            &[],
            None,
            false,
            None,
            None,
            &mut events,
        );
        assert!(matches!(result, ZoneMoveResult::Done));

        let obj = &state.objects[&moved];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert_eq!(
            obj.entered_via_ability_source,
            Some(source_id),
            "an ability-effect-driven entry must record the placing ability's source",
        );

        // CR 400.7: moving the permanent off the battlefield clears the
        // provenance — a re-entering permanent is a new object.
        let mut events2 = Vec::new();
        zones::move_to_zone(&mut state, moved, Zone::Graveyard, &mut events2);
        assert_eq!(
            state.objects[&moved].entered_via_ability_source, None,
            "battlefield exit must clear the ability-placement provenance (CR 400.7)",
        );
    }

    #[test]
    fn change_zone_all_bounce_opponent_creatures() {
        let mut state = GameState::new_two_player(42);
        let opp1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opp Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&opp1)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let opp2 = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opp Wolf".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&opp2)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Controller's creature should stay
        let mine = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "My Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&mine)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Battlefield),
                destination: Zone::Hand,
                target: TargetFilter::None,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        // All permanents bounced (filter is "Permanent" by default)
        // ChangeZoneAll uses typed TargetFilter for filtering.
    }

    #[test]
    fn change_zone_all_exile_target_player_graveyard() {
        // CR 400.12 + CR 404 + CR 406: "exile target player's graveyard"
        // (Nihil Spellbomb, Bojuka Bog, Tormod's Crypt class) must move every
        // card from the chosen player's graveyard to the exile zone.
        let mut state = GameState::new_two_player(42);

        // Five cards in opponent's (PlayerId(1)) graveyard.
        let mut opp_grave_ids = Vec::new();
        for i in 0..5 {
            let id = create_object(
                &mut state,
                CardId(100 + i),
                PlayerId(1),
                format!("Opp Card {i}"),
                Zone::Graveyard,
            );
            opp_grave_ids.push(id);
        }
        // One card in our own graveyard — must remain untouched.
        let mine = create_object(
            &mut state,
            CardId(200),
            PlayerId(0),
            "My Card".to_string(),
            Zone::Graveyard,
        );

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Graveyard),
                destination: Zone::Exile,
                target: TargetFilter::Player,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(500),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        for id in &opp_grave_ids {
            let obj = &state.objects[id];
            assert_eq!(
                obj.zone,
                Zone::Exile,
                "opponent's graveyard card {id:?} should be exiled"
            );
        }
        assert_eq!(
            state.objects[&mine].zone,
            Zone::Graveyard,
            "controller's graveyard must be untouched"
        );
    }

    #[test]
    fn change_zone_all_triggered_muzzle_skips_creature_tokens() {
        // CR 603.2 + CR 609.3: The Master, Multiplied-style statics suppress
        // triggered mass-exile effects for protected objects while the effect
        // still does as much as possible for unprotected objects.
        let mut state = GameState::new_two_player(42);
        let master = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "The Master, Multiplied".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&master)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::CantCauseSacrificeOrExile {
                    cause: ProhibitionScope::Controller,
                })
                .affected(TargetFilter::Typed(
                    TypedFilter::creature()
                        .properties(vec![FilterProp::Token])
                        .controller(ControllerRef::You),
                )),
            );

        let token = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Copied Soldier".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&token).unwrap();
            obj.is_token = true;
            obj.card_types.core_types.push(CoreType::Creature);
        }
        let nontoken = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Real Soldier".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&nontoken)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Battlefield),
                destination: Zone::Exile,
                target: TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(101),
            controller: PlayerId(0),
            source_id: ObjectId(100),
            kind: StackEntryKind::TriggeredAbility {
                source_id: ObjectId(100),
                ability: Box::new(ability.clone()),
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
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&token].zone, Zone::Battlefield);
        assert_eq!(state.objects[&nontoken].zone, Zone::Exile);
        assert_eq!(state.last_effect_count, Some(1));
    }

    #[test]
    fn change_zone_all_target_player_commander_moves_chosen_players_commander() {
        let mut state = GameState::new_two_player(42);

        let chosen_commander = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Chosen Commander".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&chosen_commander)
            .unwrap()
            .is_commander = true;

        let controller_commander = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Controller Commander".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&controller_commander)
            .unwrap()
            .is_commander = true;

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: None,
                destination: Zone::Command,
                target: TargetFilter::Typed(TypedFilter {
                    controller: Some(ControllerRef::You),
                    properties: vec![FilterProp::IsCommander],
                    ..Default::default()
                }),
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&chosen_commander].zone, Zone::Command);
        assert_eq!(state.objects[&controller_commander].zone, Zone::Battlefield);
    }

    #[test]
    fn change_zone_all_exile_target_player_graveyard_includes_stolen_then_died() {
        // CR 404.2 + CR 110.2: A creature stolen via Mind Control / Bribery
        // dies into its *owner's* graveyard, and `zones::apply_zone_exit_cleanup`
        // resets `obj.controller` back to the owner fallback on that exit (via
        // `revert_layered_characteristics_to_base`). "Exile target player's
        // graveyard" must still filter by `obj.owner`, not `obj.controller`, as
        // defence-in-depth for a hand-built or serialized state where the two
        // have diverged (e.g. loaded from an older save, or constructed directly
        // as this test does) — the filter must not depend on `obj.controller`
        // having been correctly reset.
        //
        // Regression for the bug shipped in 08ab17b97: `create_object` sets
        // `controller = owner`, so the original test could not exercise this
        // divergent state — only an explicit overwrite reproduces the case.
        let mut state = GameState::new_two_player(42);

        // Three "normal" cards in opponent's graveyard (controller == owner).
        let mut opp_grave_ids = Vec::new();
        for i in 0..3 {
            let id = create_object(
                &mut state,
                CardId(100 + i),
                PlayerId(1),
                format!("Opp Card {i}"),
                Zone::Graveyard,
            );
            opp_grave_ids.push(id);
        }
        // One stolen-then-died corpse: owner = PlayerId(1), controller =
        // PlayerId(0) (the thief). Must still be exiled when targeting
        // PlayerId(1)'s graveyard.
        let stolen = create_object(
            &mut state,
            CardId(150),
            PlayerId(1),
            "Stolen Corpse".to_string(),
            Zone::Graveyard,
        );
        if let Some(obj) = state.objects.get_mut(&stolen) {
            obj.controller = PlayerId(0);
        }
        opp_grave_ids.push(stolen);

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Graveyard),
                destination: Zone::Exile,
                target: TargetFilter::Player,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(500),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        for id in &opp_grave_ids {
            let obj = &state.objects[id];
            assert_eq!(
                obj.zone,
                Zone::Exile,
                "opponent-owned graveyard card {id:?} should be exiled regardless of stale controller",
            );
        }
    }

    #[test]
    fn change_zone_all_your_graveyard_typed_filter_uses_owner_not_stale_controller() {
        let mut state = GameState::new_two_player(42);
        let owned_land = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Owned Land".to_string(),
            Zone::Graveyard,
        );
        let stolen_then_died_land = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Stolen Then Died Land".to_string(),
            Zone::Graveyard,
        );
        let opponent_land = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Opponent Land".to_string(),
            Zone::Graveyard,
        );
        for id in [owned_land, stolen_then_died_land, opponent_land] {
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
            .get_mut(&stolen_then_died_land)
            .unwrap()
            .controller = PlayerId(1);

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::Typed(
                    TypedFilter::land()
                        .controller(ControllerRef::You)
                        .properties(vec![FilterProp::InZone {
                            zone: Zone::Graveyard,
                        }]),
                ),
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Tapped,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(500),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        for id in [owned_land, stolen_then_died_land] {
            let obj = &state.objects[&id];
            assert_eq!(obj.zone, Zone::Battlefield);
            assert!(obj.tapped);
        }
        assert_eq!(state.objects[&opponent_land].zone, Zone::Graveyard);
    }

    #[test]
    fn change_zone_all_exile_target_player_graveyard_empty_is_noop() {
        // Edge case: targeting a player with an empty graveyard is legal and
        // resolves with no zone changes. (Nihil Spellbomb's ruling allows
        // activation against any player.)
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Graveyard),
                destination: Zone::Exile,
                target: TargetFilter::Player,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(500),
            PlayerId(0),
        );
        let mut events = Vec::new();

        // Must not error.
        resolve_all(&mut state, &ability, &mut events).unwrap();
    }

    #[test]
    fn resolve_all_exile_with_until_host_leaves_creates_links() {
        // Phase 2 fix: resolve_all should create ExileLinks for UntilHostLeavesPlay
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Starcage".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);

        let c1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let c2 = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Wolf".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&c2)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Battlefield),
                destination: Zone::Exile,
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![crate::types::ability::TypeFilter::Creature],
                    controller: Some(crate::types::ability::ControllerRef::Opponent),
                    properties: vec![],
                }),
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        ability.duration = Some(crate::types::ability::Duration::UntilHostLeavesPlay);
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        // Both creatures should be exiled
        assert!(state.exile.contains(&c1), "c1 should be in exile");
        assert!(state.exile.contains(&c2), "c2 should be in exile");

        // CR 610.3a: ExileLinks should be created for each exiled object
        assert_eq!(
            state.exile_links.len(),
            2,
            "should have 2 exile links, got {}",
            state.exile_links.len()
        );
        for link in &state.exile_links {
            assert_eq!(link.source_id, source_id, "link source should be Starcage");
            assert_eq!(
                link.kind,
                ExileLinkKind::UntilSourceLeaves {
                    return_zone: Zone::Battlefield,
                },
                "should return to battlefield when source leaves"
            );
        }
    }

    #[test]
    fn resolve_all_exiled_by_source_moves_linked_and_consumes_links() {
        use crate::types::game_state::{ExileLink, ExileLinkKind};

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Starcage".into(),
            Zone::Battlefield,
        );

        // Create two exiled objects linked to source
        let exiled1 = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Bear".into(),
            Zone::Exile,
        );
        let exiled2 = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Sol Ring".into(),
            Zone::Exile,
        );
        // An unlinked exile card (shouldn't move)
        let unlinked = create_object(
            &mut state,
            CardId(4),
            PlayerId(1),
            "Swords Target".into(),
            Zone::Exile,
        );

        state.exile_links.push(ExileLink {
            exiled_id: exiled1,
            source_id,
            kind: ExileLinkKind::UntilSourceLeaves {
                return_zone: Zone::Battlefield,
            },
            supplier: None,
        });
        state.exile_links.push(ExileLink {
            exiled_id: exiled2,
            source_id,
            kind: ExileLinkKind::UntilSourceLeaves {
                return_zone: Zone::Battlefield,
            },
            supplier: None,
        });
        // Link from a different source — should not be consumed
        state.exile_links.push(ExileLink {
            exiled_id: unlinked,
            source_id: ObjectId(999),
            kind: ExileLinkKind::UntilSourceLeaves {
                return_zone: Zone::Battlefield,
            },
            supplier: None,
        });

        // CR 607.2a + CR 406.6: ChangeZoneAll with ExiledBySource moves linked cards to graveyard.
        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Exile),
                destination: Zone::Graveyard,
                target: TargetFilter::ExiledBySource,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();

        // Linked objects moved to graveyard
        assert_eq!(state.objects[&exiled1].zone, Zone::Graveyard);
        assert_eq!(state.objects[&exiled2].zone, Zone::Graveyard);
        // Unlinked object stayed in exile
        assert_eq!(state.objects[&unlinked].zone, Zone::Exile);

        // Consumed ExileLinks for source, kept unrelated link
        assert_eq!(state.exile_links.len(), 1);
        assert_eq!(state.exile_links[0].exiled_id, unlinked);
    }

    #[test]
    fn under_your_control_sets_controller_through_pipeline() {
        // CR 110.2a: controller_override should flow through the replacement pipeline,
        // not be applied as a post-move patch.
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1), // owned by player 1
            "Stolen Creature".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let source_id = ObjectId(100);
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: Some(ControllerRef::You),
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(obj_id)],
            source_id,
            PlayerId(0), // controller is player 0
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Object should be on the battlefield under player 0's control
        assert!(state.battlefield.contains(&obj_id));
        assert_eq!(
            state.objects[&obj_id].controller,
            PlayerId(0),
            "under_your_control should set controller to ability's controller"
        );
        // Owner should remain player 1
        assert_eq!(state.objects[&obj_id].owner, PlayerId(1));
    }

    #[test]
    fn enters_attacking_adds_to_combat() {
        // CR 508.4: ChangeZone with enters_attacking should place on battlefield attacking.
        let mut state = GameState::new_two_player(42);
        state.combat = Some(crate::game::combat::CombatState::default());

        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Reanimated Creature".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Creature);

        let source_id = ObjectId(100);
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: Some(ControllerRef::You),
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: true,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(obj_id)],
            source_id,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Object should be on battlefield and in combat. Entering attacking
        // does not itself tap the object; "tapped and attacking" effects set
        // `enter_tapped` separately.
        assert!(state.battlefield.contains(&obj_id));
        assert!(
            !state.objects[&obj_id].tapped,
            "CR 508.4: enters attacking alone should not set tapped"
        );
        let combat = state.combat.as_ref().unwrap();
        assert!(
            combat.attackers.iter().any(|a| a.object_id == obj_id),
            "CR 508.4: should be in combat attackers"
        );
    }

    #[test]
    fn origin_zone_mismatch_skips_move() {
        // CR 400.7: If an origin zone is specified and the object is no longer
        // in that zone, the zone change should be skipped.
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Dead Creature".to_string(),
            Zone::Graveyard,
        );

        // Try to exile from battlefield, but object is in graveyard
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Battlefield),
                destination: Zone::Exile,
                target: TargetFilter::SelfRef,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            obj_id,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Object should remain in graveyard — not moved to exile
        assert!(
            state.players[0].graveyard.contains(&obj_id),
            "object should stay in graveyard when origin zone mismatches"
        );
        assert!(
            !state.exile.contains(&obj_id),
            "object should NOT be exiled when origin zone mismatches"
        );
        // No ZoneChanged events should have been emitted
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, crate::types::events::GameEvent::ZoneChanged { .. })),
            "no ZoneChanged event should fire for origin mismatch"
        );
    }

    #[test]
    fn empty_targets_from_hand_sets_effect_zone_choice_and_preserves_flags() {
        let mut state = GameState::new_two_player(42);
        let a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Hand A".to_string(),
            Zone::Hand,
        );
        let b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Hand B".to_string(),
            Zone::Hand,
        );
        // CR 712.11a: only a double-faced card can be put onto the battlefield transformed.
        for id in [a, b] {
            state.objects.get_mut(&id).unwrap().back_face =
                Some(crate::game::game_object::BackFaceData::default());
        }
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Hand),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: true,
                enters_under: Some(ControllerRef::You),
                enter_tapped: crate::types::zones::EtbTapState::Tapped,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                up_to,
                effect_kind,
                zone,
                destination,
                enter_tapped,
                enter_transformed,
                enters_under_player,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 1);
                assert!(*up_to);
                assert_eq!(*effect_kind, EffectKind::ChangeZone);
                assert_eq!(*zone, Zone::Hand);
                assert_eq!(*destination, Some(Zone::Battlefield));
                assert!(cards.contains(&a));
                assert!(cards.contains(&b));
                assert!(enter_tapped.is_tapped());
                assert!(*enter_transformed);
                // CR 110.2a: WaitingFor carries the resolved player id, not a
                // boolean. Ability controller in this test is PlayerId(0).
                assert_eq!(*enters_under_player, Some(PlayerId(0)));
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }
    }

    #[test]
    fn empty_targets_from_hand_with_single_card_auto_moves_and_records_count() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Only Hand Card".to_string(),
            Zone::Hand,
        );
        let ability = make_hand_choice_ability(false);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.battlefield.contains(&obj_id));
        assert!(!state.players[0].hand.contains(&obj_id));
        assert_eq!(state.last_effect_count, Some(1));
    }

    #[test]
    fn mandatory_empty_target_hand_move_without_cards_sets_failure_flag() {
        let mut state = GameState::new_two_player(42);
        let ability = make_hand_choice_ability(false);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.cost_payment_failed_flag);
    }

    #[test]
    fn graveyard_arrival_result_rejects_a_later_incarnation_in_the_same_zone() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::ability::{ReturnResultId, ReturnResultReadSpec};

        let mut scenario = GameScenario::new();
        let original = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let fresh = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
        let mut runner = scenario.build();
        let state = runner.state_mut();
        let mut events = Vec::new();
        for id in [original, fresh] {
            zones::move_to_zone(state, id, Zone::Graveyard, &mut events);
        }
        let records = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::ZoneChanged { record, .. } => Some((**record).clone()),
                _ => None,
            })
            .collect();
        let occurrence = crate::types::game_state::ReturnResultOccurrenceId(0);
        let result = ReturnResultId(1);
        state
            .return_result_frames
            .insert(occurrence, Default::default());
        state.active_return_result_occurrence = Some(occurrence);
        crate::game::effects::publish_return_result(state, occurrence, result, records).unwrap();
        let mut ability = ResolvedAbility::new(Effect::NoOp, vec![], ObjectId(100), P0);
        ability.reads_return_result = Some((
            result,
            crate::types::ability::InstructionResultRead::ZoneChanges(ReturnResultReadSpec {
                noun: TargetFilter::Any,
                destination: Zone::Graveyard,
                recipient: ControllerRef::You,
            }),
        ));
        // CR 117.2e: Starfall offers the return during uninterrupted
        // resolution, so model the stale-result edge at the candidate reader.
        zones::move_to_zone(state, original, Zone::Exile, &mut events);
        zones::move_to_zone(state, original, Zone::Graveyard, &mut events);
        assert_eq!(state.objects[&original].zone, Zone::Graveyard);
        // CR 400.7j: the later arrival is a different object even at the same id.
        assert_eq!(
            resolution_zone_candidates(
                state,
                &ability,
                &TargetFilter::Any,
                P0,
                &[Zone::Graveyard],
                Zone::Battlefield,
            ),
            vec![fresh]
        );
    }

    #[test]
    fn exact_zero_graveyard_return_completes_without_effect_zone_choice() {
        let mut state = GameState::new_two_player(42);
        let rage = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Worldsoul's Rage".to_string(),
            Zone::Graveyard,
        );
        let overlook = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Riveteers Overlook".to_string(),
            Zone::Graveyard,
        );
        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Hand,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.target_choice_timing = TargetChoiceTiming::Resolution;
        ability.multi_target = Some(MultiTargetSpec::exact(QuantityExpr::Fixed { value: 0 }));
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!matches!(
            state.waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ));
        assert!(state.players[0].graveyard.contains(&rage));
        assert!(state.players[0].graveyard.contains(&overlook));
        assert!(state.players[0].hand.is_empty());
        assert_eq!(state.last_effect_count, Some(0));
        assert!(!state.cost_payment_failed_flag);
    }

    #[test]
    fn relative_controller_filter_uses_targeted_player_for_change_zone_effects() {
        let mut state = GameState::new_two_player(42);
        let battlefield_creature = create_object(
            &mut state,
            CardId(20),
            PlayerId(1),
            "Opponent Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&battlefield_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let graveyard_card = create_object(
            &mut state,
            CardId(21),
            PlayerId(1),
            "Opponent Graveyard Card".to_string(),
            Zone::Graveyard,
        );

        let ability = ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Typed(
                    TypedFilter::default()
                        .controller(crate::types::ability::ControllerRef::Opponent),
                ),
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(200),
            PlayerId(0),
        )
        .sub_ability(
            ResolvedAbility::new(
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: Some(Zone::Battlefield),
                    destination: Zone::Exile,
                    target: TargetFilter::Typed(
                        TypedFilter::creature()
                            .controller(crate::types::ability::ControllerRef::You),
                    ),
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
                vec![],
                ObjectId(200),
                PlayerId(0),
            )
            .sub_ability(ResolvedAbility::new(
                Effect::ChangeZoneAll {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    origin: Some(Zone::Graveyard),
                    destination: Zone::Exile,
                    target: TargetFilter::Typed(TypedFilter {
                        controller: Some(crate::types::ability::ControllerRef::You),
                        properties: vec![crate::types::ability::FilterProp::InZone {
                            zone: Zone::Graveyard,
                        }],
                        ..Default::default()
                    }),
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    library_position: None,
                    library_shuffle: Default::default(),
                    random_order: false,
                    host_restriction: None,
                },
                vec![],
                ObjectId(200),
                PlayerId(0),
            )),
        );

        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert_eq!(
            state.objects.get(&battlefield_creature).unwrap().zone,
            Zone::Exile
        );
        assert_eq!(
            state.objects.get(&graveyard_card).unwrap().zone,
            Zone::Exile
        );
    }

    #[test]
    fn parent_target_slot_keeps_goblin_welder_targets_distinct_after_sacrifice() {
        let mut state = GameState::new_two_player(42);
        let battlefield_artifact = create_object(
            &mut state,
            CardId(30),
            PlayerId(0),
            "Battlefield Artifact".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&battlefield_artifact)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);
        let graveyard_artifact = create_object(
            &mut state,
            CardId(31),
            PlayerId(0),
            "Graveyard Artifact".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&graveyard_artifact)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);

        let ability = ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Any,
            },
            vec![
                TargetRef::Object(battlefield_artifact),
                TargetRef::Object(graveyard_artifact),
            ],
            ObjectId(200),
            PlayerId(0),
        )
        .sub_ability(
            ResolvedAbility::new(
                Effect::Sacrifice {
                    target: TargetFilter::ParentTargetSlot { index: 0 },
                    count: crate::types::ability::QuantityExpr::Fixed { value: 1 }.into(),
                    min_count: 0,
                },
                vec![],
                ObjectId(200),
                PlayerId(0),
            )
            .sub_ability(ResolvedAbility::new(
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: Some(Zone::Graveyard),
                    destination: Zone::Battlefield,
                    target: TargetFilter::ParentTargetSlot { index: 1 },
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
                vec![],
                ObjectId(200),
                PlayerId(0),
            )),
        );

        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert_eq!(
            state.objects.get(&battlefield_artifact).unwrap().zone,
            Zone::Graveyard
        );
        assert_eq!(
            state.objects.get(&graveyard_artifact).unwrap().zone,
            Zone::Battlefield
        );
    }

    #[test]
    fn scoped_player_target_does_not_rebind_your_hand_change_zone() {
        let mut state = GameState::new_two_player(42);
        let controller_card = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Controller Hand Card".to_string(),
            Zone::Hand,
        );
        let opponent_card = create_object(
            &mut state,
            CardId(21),
            PlayerId(1),
            "Opponent Hand Card".to_string(),
            Zone::Hand,
        );

        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Hand),
                destination: Zone::Battlefield,
                target: TargetFilter::Typed(
                    TypedFilter::card().controller(crate::types::ability::ControllerRef::You),
                ),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(200),
            PlayerId(0),
        );
        ability.set_scoped_player_recursive(PlayerId(1));

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects.get(&controller_card).unwrap().zone,
            Zone::Battlefield
        );
        assert_eq!(state.objects.get(&opponent_card).unwrap().zone, Zone::Hand);
    }

    #[test]
    fn scoped_player_hand_change_zone_choice_uses_scoped_player() {
        let mut state = GameState::new_two_player(42);
        let controller_card = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Controller Hand Creature".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&controller_card)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let opponent_a = create_object(
            &mut state,
            CardId(21),
            PlayerId(1),
            "Opponent Hand Creature A".to_string(),
            Zone::Hand,
        );
        let opponent_b = create_object(
            &mut state,
            CardId(22),
            PlayerId(1),
            "Opponent Hand Creature B".to_string(),
            Zone::Hand,
        );
        for id in [opponent_a, opponent_b] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Hand),
                destination: Zone::Battlefield,
                target: TargetFilter::Typed(
                    TypedFilter::creature().controller(ControllerRef::ScopedPlayer),
                ),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(200),
            PlayerId(0),
        );
        ability.set_scoped_player_recursive(PlayerId(1));

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                let mut actual = cards.clone();
                actual.sort_by_key(|id| id.0);
                let mut expected = vec![opponent_a, opponent_b];
                expected.sort_by_key(|id| id.0);
                assert_eq!(*player, PlayerId(1));
                assert_eq!(
                    actual, expected,
                    "scoped-player hand choice must exclude controller hand cards"
                );
            }
            other => panic!("expected EffectZoneChoice for scoped player, got {other:?}"),
        }
        assert_eq!(
            state.objects.get(&controller_card).unwrap().zone,
            Zone::Hand
        );
    }

    #[test]
    fn optional_targeting_with_zero_targets_resolves_as_noop() {
        // CR 115.6: "up to one target" with 0 chosen should not fall through
        // to the untargeted zone-scan path.
        let mut state = GameState::new_two_player(42);
        let creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bystander".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Battlefield),
                destination: Zone::Exile,
                target: TargetFilter::Typed(crate::types::ability::TypedFilter::creature()),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![], // zero targets chosen
            ObjectId(900),
            PlayerId(0),
        );
        ability.optional_targeting = true;

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // Creature should remain on the battlefield — not exiled, not offered as a choice.
        assert_eq!(
            state.objects.get(&creature).unwrap().zone,
            Zone::Battlefield
        );
        assert!(
            !matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }),
            "should not prompt for zone choice when optional targeting chose 0"
        );
    }

    #[test]
    fn multi_target_min_zero_with_zero_targets_resolves_as_noop() {
        // CR 115.6: `multi_target.min = 0` is the same zero-target choice as
        // `optional_targeting`; it must not fall through to resolution-time
        // zone scanning after the player chooses no targets.
        let mut state = GameState::new_two_player(42);
        let creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bystander".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Battlefield),
                destination: Zone::Exile,
                target: TargetFilter::Typed(crate::types::ability::TypedFilter::creature()),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![], // zero targets chosen
            ObjectId(900),
            PlayerId(0),
        );
        ability.multi_target = Some(MultiTargetSpec::fixed(0, 1));

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects.get(&creature).unwrap().zone,
            Zone::Battlefield
        );
        assert!(
            !state.cost_payment_failed_flag,
            "zero chosen targets for min=0 targeting must not signal payment failure"
        );
        assert!(
            !matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }),
            "should not prompt for zone choice when multi-target min=0 chose 0"
        );
    }

    /// CR 401.4: Mass library-bottom placement must prompt each card's owner to
    /// arrange order, not the spell's `filter_controller` when those differ.
    #[test]
    fn change_zone_all_library_bottom_order_prompts_card_owner_not_controller() {
        let mut state = GameState::new_two_player(42);
        let card_a = create_object(
            &mut state,
            CardId(701),
            PlayerId(1),
            "Opponent Revealed A".to_string(),
            Zone::Library,
        );
        let card_b = create_object(
            &mut state,
            CardId(702),
            PlayerId(1),
            "Opponent Revealed B".to_string(),
            Zone::Library,
        );
        let card_c = create_object(
            &mut state,
            CardId(703),
            PlayerId(1),
            "Opponent Revealed C".to_string(),
            Zone::Library,
        );
        state.players[1].library = im::vector![card_a, card_b, card_c];
        state.last_revealed_ids = vec![card_a, card_b, card_c];

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Library),
                destination: Zone::Library,
                target: TargetFilter::LastRevealed,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: Some(LibraryPosition::Bottom),
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(900),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                effect_kind,
                mass_library_order,
                ..
            } => {
                assert_eq!(
                    *player,
                    PlayerId(1),
                    "opponent-owned cards must be ordered by their owner, not the caster"
                );
                assert_eq!(cards.len(), 3);
                assert_eq!(*effect_kind, EffectKind::PutAtLibraryPosition);
                let batch = mass_library_order
                    .as_ref()
                    .expect("fresh mass ordering prompt carries exact member identities");
                assert_eq!(batch.owner, PlayerId(1));
                assert_eq!(
                    batch
                        .members
                        .iter()
                        .map(|member| member.identity.object_id)
                        .collect::<Vec<_>>(),
                    *cards
                );
                assert!(batch
                    .members
                    .iter()
                    .all(|member| member.origin == Zone::Library));
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }
    }

    /// A `ChangeZoneAll` Library → Library bottom placement of the last
    /// revealed cards, with no ordering randomization (CR 401.4).
    fn library_bottom_change_zone_all(source_id: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Library),
                destination: Zone::Library,
                target: TargetFilter::LastRevealed,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: Some(LibraryPosition::Bottom),
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        )
    }

    fn library_ids(state: &GameState, player: PlayerId) -> Vec<ObjectId> {
        state.players[player.0 as usize]
            .library
            .iter()
            .copied()
            .collect()
    }

    fn put_at_library_position_resolutions(events: &[GameEvent]) -> usize {
        events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::PutAtLibraryPosition,
                        ..
                    }
                )
            })
            .count()
    }

    /// Two owners' revealed library cards are put on the bottom at once:
    /// P0 owns `p0_card`; P1 owns `p1_a`, `p1_b` above an unrevealed `deep`.
    /// P1 is active, so P1 chooses first (CR 101.4). The resolution has opened
    /// P1's prompt. Returns `(state, p0_card, p1_a, p1_b, deep)`.
    fn two_owner_library_bottom_arrangement() -> (GameState, ObjectId, ObjectId, ObjectId, ObjectId)
    {
        let mut state = GameState::new_two_player(42);
        let p0_card = create_object(
            &mut state,
            CardId(711),
            PlayerId(0),
            "Self Revealed".to_string(),
            Zone::Library,
        );
        let p1_a = create_object(
            &mut state,
            CardId(712),
            PlayerId(1),
            "Opponent Revealed A".to_string(),
            Zone::Library,
        );
        let p1_b = create_object(
            &mut state,
            CardId(713),
            PlayerId(1),
            "Opponent Revealed B".to_string(),
            Zone::Library,
        );
        let deep = create_object(
            &mut state,
            CardId(714),
            PlayerId(1),
            "Opponent Unrevealed".to_string(),
            Zone::Library,
        );
        state.players[0].library = im::vector![p0_card];
        state.players[1].library = im::vector![p1_a, p1_b, deep];
        state.last_revealed_ids = vec![p0_card, p1_a, p1_b];
        state.active_player = PlayerId(1);

        let mut events = Vec::new();
        resolve_all(
            &mut state,
            &library_bottom_change_zone_all(ObjectId(901)),
            &mut events,
        )
        .unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                mass_library_order,
                ..
            } => {
                assert_eq!(
                    *player,
                    PlayerId(1),
                    "APNAP: active player's batch first even when active player is not seat 0"
                );
                let mut sorted = cards.clone();
                sorted.sort_by_key(|id| id.0);
                let mut expect = vec![p1_a, p1_b];
                expect.sort_by_key(|id| id.0);
                assert_eq!(sorted, expect);
                assert_eq!(
                    mass_library_order.as_ref().map(|batch| batch.owner),
                    Some(PlayerId(1))
                );
            }
            other => panic!("expected first-owner EffectZoneChoice, got {other:?}"),
        }
        assert!(
            state
                .pending_mass_library_order_choice
                .as_ref()
                .is_some_and(|pending| {
                    matches!(
                        &pending.remaining_batches,
                        crate::types::game_state::PendingMassLibraryOrderBatches::Typed(batches)
                            if batches.len() == 1 && batches[0].owner == PlayerId(0)
                    )
                }),
            "non-active owner batch must remain queued"
        );
        (state, p0_card, p1_a, p1_b, deep)
    }

    fn assert_owner_prompt(state: &GameState, owner: PlayerId, expected: &[ObjectId]) {
        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                mass_library_order,
                ..
            } => {
                assert_eq!(*player, owner, "the next owner receives their batch");
                assert_eq!(cards, expected);
                assert_eq!(
                    mass_library_order.as_ref().map(|batch| batch.owner),
                    Some(owner)
                );
            }
            other => panic!("expected {owner:?}'s EffectZoneChoice, got {other:?}"),
        }
    }

    /// CR 101.4 + CR 401.4: when one mass move covers several owners' cards,
    /// each owner chooses in APNAP order and every card moves together after
    /// the last choice. The first owner's submission moves nothing; the last
    /// one moves all three cards in one completion over the whole set.
    ///
    /// REVERT-FAILING: with per-owner delivery restored, P1's cards are already
    /// at the bottom when P0 is prompted, and the count covers only P0's card.
    #[test]
    fn change_zone_all_library_order_collects_each_owner_before_one_move() {
        let (mut state, p0_card, p1_a, p1_b, deep) = two_owner_library_bottom_arrangement();

        let first = apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![p1_b, p1_a],
            },
        )
        .unwrap();
        assert_eq!(
            library_ids(&state, PlayerId(1)),
            vec![p1_a, p1_b, deep],
            "CR 101.4: nothing moves before the last owner chooses"
        );
        let pending = state
            .pending_mass_library_order_choice
            .as_ref()
            .expect("the collected order is carried to the last owner");
        assert!(pending.remaining_batches.is_empty());
        assert_eq!(pending.resolving_entry, None);
        assert_eq!(pending.arranged_batches.len(), 1);
        assert_eq!(pending.arranged_batches[0].owner, PlayerId(1));
        assert_eq!(
            pending.arranged_batches[0]
                .members
                .iter()
                .map(|member| member.identity.object_id)
                .collect::<Vec<_>>(),
            vec![p1_b, p1_a],
            "P1's submitted order is recorded"
        );
        assert_owner_prompt(&state, PlayerId(0), &[p0_card]);

        let last = apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![p0_card],
            },
        )
        .unwrap();
        assert_eq!(library_ids(&state, PlayerId(1)), vec![deep, p1_b, p1_a]);
        assert_eq!(library_ids(&state, PlayerId(0)), vec![p0_card]);
        assert_eq!(state.last_effect_count, Some(3));
        assert_eq!(
            put_at_library_position_resolutions(&first.events)
                + put_at_library_position_resolutions(&last.events),
            1,
            "one arrangement completes once"
        );
        assert!(state.pending_mass_library_order_choice.is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    /// CR 400.7: a collected member that changes zones before the last owner
    /// chooses is a new object; the instruction no longer finds it, so it is
    /// left where it is while the rest of the arrangement moves.
    ///
    /// Paired positive: `change_zone_all_library_order_collects_each_owner_before_one_move`
    /// moves `p1_a` on the identical fixture.
    #[test]
    fn change_zone_all_library_order_skips_a_collected_member_that_changed_identity() {
        let (mut state, p0_card, p1_a, p1_b, deep) = two_owner_library_bottom_arrangement();
        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![p1_b, p1_a],
            },
        )
        .unwrap();
        state.objects.get_mut(&p1_a).unwrap().incarnation += 1;

        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![p0_card],
            },
        )
        .expect("the last owner's choice still completes");
        assert_eq!(library_ids(&state, PlayerId(1)), vec![p1_a, deep, p1_b]);
        assert_eq!(state.last_effect_count, Some(2));
        assert!(state.pending_mass_library_order_choice.is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    /// Which part of a foreign carrier fails to bind to the answered prompt.
    enum ForeignCarrier {
        /// A carrier written by another instruction's source.
        OtherSource,
        /// The same instruction fields, but bound to a resolution that is not
        /// the one now resolving.
        OtherResolution,
        /// A carrier that binds (same fields, no entry provenance).
        Binding,
    }

    fn submit_single_owner_order_beside(
        carrier: ForeignCarrier,
    ) -> (GameState, ObjectId, ObjectId) {
        let mut state = GameState::new_two_player(42);
        let p0_card = create_object(
            &mut state,
            CardId(721),
            PlayerId(0),
            "Self Card".to_string(),
            Zone::Library,
        );
        let p0_deep = create_object(
            &mut state,
            CardId(722),
            PlayerId(0),
            "Self Deep".to_string(),
            Zone::Library,
        );
        let p1_a = create_object(
            &mut state,
            CardId(723),
            PlayerId(1),
            "Opponent Revealed A".to_string(),
            Zone::Library,
        );
        let p1_b = create_object(
            &mut state,
            CardId(724),
            PlayerId(1),
            "Opponent Revealed B".to_string(),
            Zone::Library,
        );
        let deep = create_object(
            &mut state,
            CardId(725),
            PlayerId(1),
            "Opponent Unrevealed".to_string(),
            Zone::Library,
        );
        state.players[0].library = im::vector![p0_card, p0_deep];
        state.players[1].library = im::vector![p1_a, p1_b, deep];
        state.last_revealed_ids = vec![p1_a, p1_b];

        resolve_all(
            &mut state,
            &library_bottom_change_zone_all(ObjectId(902)),
            &mut Vec::new(),
        )
        .unwrap();
        let (source_id, library_position, track_exiled_by_source, duration) =
            match &state.waiting_for {
                WaitingFor::EffectZoneChoice {
                    player,
                    source_id,
                    library_position,
                    track_exiled_by_source,
                    duration,
                    ..
                } => {
                    assert_eq!(*player, PlayerId(1));
                    (
                        *source_id,
                        library_position
                            .clone()
                            .expect("owner prompt names a position"),
                        *track_exiled_by_source,
                        duration.clone(),
                    )
                }
                other => panic!("expected P1's ordering prompt, got {other:?}"),
            };
        assert!(
            state.pending_mass_library_order_choice.is_none(),
            "a single-owner arrangement writes no carrier"
        );

        let (source_id, resolving_entry) = match carrier {
            ForeignCarrier::OtherSource => (ObjectId(source_id.0 + 1000), None),
            ForeignCarrier::OtherResolution => (source_id, Some(ObjectId(4242))),
            ForeignCarrier::Binding => (source_id, None),
        };
        state.pending_mass_library_order_choice = Some(Box::new(
            crate::types::game_state::PendingMassLibraryOrderChoice {
                source_id,
                library_position,
                track_exiled_by_source,
                duration,
                remaining_batches: crate::types::game_state::PendingMassLibraryOrderBatches::Typed(
                    Vec::new(),
                ),
                arranged_batches: vec![MassLibraryOrderBatch {
                    owner: PlayerId(0),
                    members: vec![MassLibraryOrderMember::card(
                        ObjectIncarnationRef::from_object(&state.objects[&p0_card]),
                        Zone::Library,
                    )],
                    arranger: None,
                }],
                resolving_entry,
                arranger_election: None,
            },
        ));

        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![p1_b, p1_a],
            },
        )
        .expect("P1 submits their order");
        assert_eq!(library_ids(&state, PlayerId(1)), vec![deep, p1_b, p1_a]);
        assert!(state.pending_mass_library_order_choice.is_none());
        (state, p0_card, p0_deep)
    }

    /// CR 608.2c + CR 401.4: a carrier that does not belong to the answered
    /// arrangement — another instruction's source, or another resolution — is
    /// discarded, never merged into this owner's move.
    ///
    /// Paired positive (reach guard): a binding carrier on the same fixture
    /// does merge, so the discarded variants are not vacuous.
    #[test]
    fn owner_arrangement_discards_a_carrier_bound_to_another_instruction() {
        for carrier in [ForeignCarrier::OtherSource, ForeignCarrier::OtherResolution] {
            let (state, p0_card, p0_deep) = submit_single_owner_order_beside(carrier);
            assert_eq!(
                library_ids(&state, PlayerId(0)),
                vec![p0_card, p0_deep],
                "a foreign carrier's collected order never moves"
            );
            assert_eq!(state.last_effect_count, Some(2));
        }

        let (state, p0_card, p0_deep) = submit_single_owner_order_beside(ForeignCarrier::Binding);
        assert_eq!(
            library_ids(&state, PlayerId(0)),
            vec![p0_deep, p0_card],
            "reach guard: a binding carrier's collected order moves with this one"
        );
        assert_eq!(state.last_effect_count, Some(3));
    }

    /// CR 104.1: when a departure ends the game mid-arrangement, the collected
    /// orders are retired with it.
    #[test]
    fn owner_arrangement_carrier_is_retired_at_game_over() {
        let (mut state, p0_card, p1_a, p1_b, _deep) = two_owner_library_bottom_arrangement();
        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![p1_b, p1_a],
            },
        )
        .unwrap();
        assert_owner_prompt(&state, PlayerId(0), &[p0_card]);
        assert!(state.pending_mass_library_order_choice.is_some());

        apply_as_current(
            &mut state,
            GameAction::Concede {
                player_id: PlayerId(0),
            },
        )
        .unwrap();
        assert_eq!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            }
        );
        assert!(state.pending_mass_library_order_choice.is_none());
    }

    /// The three-player board of the elected-arranger rows. P1 and P2 each own
    /// two library cards above a deeper one; an activated ability of P0
    /// (source `ObjectId(903)`) is resolving, so an arrangement it opens binds
    /// to its stack entry and its elections read P0 as the object's controller.
    /// Returns `(state, [p1_a, p1_b, p1_deep, p2_a, p2_b, p2_deep])`.
    fn named_arranger_election_board() -> (GameState, [ObjectId; 6]) {
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        let mut cards = Vec::new();
        for (cid, owner) in [(731, 1), (732, 1), (733, 1), (734, 2), (735, 2), (736, 2)] {
            cards.push(create_object(
                &mut state,
                CardId(cid),
                PlayerId(owner),
                format!("Library Card {cid}"),
                Zone::Library,
            ));
        }
        let [p1_a, p1_b, p1_deep, p2_a, p2_b, p2_deep]: [ObjectId; 6] =
            cards.try_into().expect("six library cards");
        state.players[1].library = im::vector![p1_deep, p1_a, p1_b];
        state.players[2].library = im::vector![p2_deep, p2_a, p2_b];
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(950),
            source_id: ObjectId(903),
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: ObjectId(903),
                ability: Box::new(library_bottom_change_zone_all(ObjectId(903))),
            },
        });
        (state, [p1_a, p1_b, p1_deep, p2_a, p2_b, p2_deep])
    }

    /// `(player, owner, arranger)` of the open ordering prompt.
    fn ordering_prompt_of(state: &GameState) -> (PlayerId, PlayerId, Option<PlayerId>) {
        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                mass_library_order: Some(batch),
                ..
            } => (*player, batch.owner, batch.arranger),
            other => panic!("expected an arrangement prompt, got {other:?}"),
        }
    }

    /// `(elector, candidates, source)` of the open substitute-arranger election.
    fn arranger_election_of(state: &GameState) -> (PlayerId, Vec<PlayerId>, ObjectId) {
        match &state.waiting_for {
            WaitingFor::ChooseFromZoneOpponentChooser {
                player,
                candidates,
                ability,
                purpose: ZoneOpponentChooserPurpose::SubstituteArranger,
                ..
            } => (*player, candidates.clone(), ability.source_id),
            other => panic!("expected a substitute-arranger election, got {other:?}"),
        }
    }

    /// `(owner, arranger)` of the batch the carrier holds for the open election.
    fn held_election_batch(state: &GameState) -> (PlayerId, Option<PlayerId>) {
        let batch = state
            .pending_mass_library_order_choice
            .as_ref()
            .and_then(|pending| pending.arranger_election.as_ref())
            .expect("the carrier holds the batch awaiting its arranger");
        (batch.owner, batch.arranger)
    }

    /// CR 800.4g + CR 800.4h + CR 401.4 + CR 101.4: P0 names itself arranger of
    /// P1's and P2's batches and concedes at P1's batch. Each owner's
    /// arrangement is its own choice, so each batch whose named arranger has
    /// left gets its own election, held by P1, the next player in turn order
    /// after the departed controller: P1 elects P2 for P1's batch, then — when
    /// the queued batch, which still names the departed P0, is reached — P1
    /// elects themself for P2's batch. Each answered order lands in its owner's
    /// library, and nothing moves until the last batch is arranged.
    ///
    /// No printed card in the controller-arranged class places more than one
    /// owner's cards, so this queue is reached only from a constructed
    /// arrangement.
    ///
    /// REVERT-FAILING: without the queued batch's election, (4) fails — P2's
    /// batch is published to the departed P0 once P2 submits P1's.
    #[test]
    fn departed_arranger_batches_are_each_elected_and_move_together() {
        let (mut state, [p1_a, p1_b, p1_deep, p2_a, p2_b, p2_deep]) =
            named_arranger_election_board();
        open_owner_library_arrangement(
            &mut state,
            vec![
                (PlayerId(1), vec![p1_a, p1_b]),
                (PlayerId(2), vec![p2_a, p2_b]),
            ],
            Some(PlayerId(0)),
            ObjectId(903),
            LibraryPosition::Top,
            false,
            None,
        );
        // (1) Reach guard: P0 arranges P1's batch, and P2's batch is queued for P0.
        assert_eq!(
            ordering_prompt_of(&state),
            (PlayerId(0), PlayerId(1), Some(PlayerId(0)))
        );

        // (2) CR 800.4g + CR 800.4h: P1 elects the arranger of P1's batch.
        let conceded = apply_as_current(
            &mut state,
            GameAction::Concede {
                player_id: PlayerId(0),
            },
        )
        .expect("P0 concedes");
        assert_eq!(
            arranger_election_of(&state),
            (PlayerId(1), vec![PlayerId(1), PlayerId(2)], ObjectId(903))
        );
        assert_eq!(
            held_election_batch(&state),
            (PlayerId(1), Some(PlayerId(0)))
        );
        assert_eq!(state.priority_player, PlayerId(1));
        assert_eq!(put_at_library_position_resolutions(&conceded.events), 0);

        // CR 701.20a + CR 401.4: the reveal membership of an owner-ordered pile
        // must survive the elections standing between the reveal and the
        // placement, or the CR 701.20d retirement never finds the cards.
        let seeded: Vec<(ObjectId, u64)> = [p1_a, p1_b, p2_a, p2_b]
            .into_iter()
            .map(|card| {
                state.revealed_cards.insert(card);
                (card, state.objects[&card].incarnation)
            })
            .collect();

        // (3) P2 is elected and arranges P1's batch.
        apply_as_current(
            &mut state,
            GameAction::ChooseZoneOpponentChooser {
                opponent: PlayerId(2),
            },
        )
        .expect("P1 elects P2");
        assert_eq!(
            ordering_prompt_of(&state),
            (PlayerId(2), PlayerId(1), Some(PlayerId(2)))
        );
        assert_eq!(state.priority_player, PlayerId(2));
        assert!(
            seeded
                .iter()
                .all(|(card, _)| state.revealed_cards.contains(card)),
            "the election answer keeps the arrangement's reveal membership"
        );

        // (4) REVERT-FAILING: the queued batch still names the departed P0, so
        // it is elected too, by P1 again.
        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![p1_b, p1_a],
            },
        )
        .expect("P2 arranges P1's batch");
        assert_eq!(
            arranger_election_of(&state),
            (PlayerId(1), vec![PlayerId(1), PlayerId(2)], ObjectId(903))
        );
        assert_eq!(
            held_election_batch(&state),
            (PlayerId(2), Some(PlayerId(0)))
        );
        assert_eq!(
            library_ids(&state, PlayerId(1)),
            vec![p1_deep, p1_a, p1_b],
            "CR 101.4: nothing moves before the last batch is arranged"
        );
        assert_eq!(library_ids(&state, PlayerId(2)), vec![p2_deep, p2_a, p2_b]);

        // (5) P1 elects themself for P2's batch.
        apply_as_current(
            &mut state,
            GameAction::ChooseZoneOpponentChooser {
                opponent: PlayerId(1),
            },
        )
        .expect("P1 elects themself");
        assert_eq!(
            ordering_prompt_of(&state),
            (PlayerId(1), PlayerId(2), Some(PlayerId(1)))
        );

        // (6) Both orders move together, each into its owner's library.
        let completed = apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![p2_b, p2_a],
            },
        )
        .expect("P1 arranges P2's batch");
        assert_eq!(library_ids(&state, PlayerId(1)), vec![p1_b, p1_a, p1_deep]);
        assert_eq!(library_ids(&state, PlayerId(2)), vec![p2_b, p2_a, p2_deep]);
        assert_eq!(put_at_library_position_resolutions(&completed.events), 1);
        assert!(state.pending_mass_library_order_choice.is_none());
        // CR 701.20d: the one simultaneous arrangement reorders both piles, so
        // every revealed member retires and becomes a new object.
        for (card, incarnation) in seeded {
            assert_eq!(
                state.objects[&card].incarnation,
                incarnation + 1,
                "{card:?} is a new object after the arrangement"
            );
        }
        assert!(
            state.revealed_cards.is_empty(),
            "no arranged card is still revealed"
        );
    }

    /// CR 608.2m + CR 800.4g + CR 800.4h: a departed controller's resolution
    /// reaches an instruction that names the departed controller as arranger.
    /// The arrangement opens on an election: P1, the next player in turn order
    /// after P0, elects P2, whose order is the exact top of P1's library.
    ///
    /// Paired positive: the same arrangement with P0 still in the game opens
    /// P0's ordering prompt directly, with no carrier.
    ///
    /// REVERT-FAILING: without the open-time election, the first prompt names
    /// the departed P0.
    #[test]
    fn named_arranger_who_has_left_is_elected_when_the_arrangement_opens() {
        let open = |state: &mut GameState, cards: Vec<ObjectId>| {
            open_owner_library_arrangement(
                state,
                vec![(PlayerId(1), cards)],
                Some(PlayerId(0)),
                ObjectId(903),
                LibraryPosition::Top,
                false,
                None,
            );
        };

        let (mut living, [a, b, ..]) = named_arranger_election_board();
        open(&mut living, vec![a, b]);
        assert_eq!(
            ordering_prompt_of(&living),
            (PlayerId(0), PlayerId(1), Some(PlayerId(0))),
            "paired positive: a living named arranger is prompted directly"
        );
        assert!(living.pending_mass_library_order_choice.is_none());

        let (mut state, [a, b, deep, ..]) = named_arranger_election_board();
        state.players[0].is_eliminated = true;
        state.eliminated_players.push(PlayerId(0));
        open(&mut state, vec![a, b]);
        assert_eq!(
            arranger_election_of(&state),
            (PlayerId(1), vec![PlayerId(1), PlayerId(2)], ObjectId(903))
        );
        assert_eq!(
            held_election_batch(&state),
            (PlayerId(1), Some(PlayerId(0)))
        );

        apply_as_current(
            &mut state,
            GameAction::ChooseZoneOpponentChooser {
                opponent: PlayerId(2),
            },
        )
        .expect("P1 elects P2");
        assert_eq!(
            ordering_prompt_of(&state),
            (PlayerId(2), PlayerId(1), Some(PlayerId(2)))
        );
        assert!(
            state.pending_mass_library_order_choice.is_none(),
            "a single-batch arrangement keeps no carrier once its election is answered"
        );
        let completed = apply_as_current(&mut state, GameAction::SelectCards { cards: vec![b, a] })
            .expect("P2 arranges P1's batch");
        assert_eq!(library_ids(&state, PlayerId(1)), vec![b, a, deep]);
        assert_eq!(put_at_library_position_resolutions(&completed.events), 1);
    }

    /// CR 101.1 + CR 401.4 + CR 101.4: a named arranger who orders two owners'
    /// cards answers each owner's batch in turn; each recorded order stays keyed
    /// to the library's owner, so both libraries receive the arranger's order in
    /// the one simultaneous move.
    ///
    /// No printed card in the controller-arranged class places more than one
    /// owner's cards, so this queue is reached only from a constructed
    /// arrangement.
    ///
    /// REVERT-FAILING: with the answered batch keyed to the answering player
    /// instead of its owner, P1's recorded order is dropped at the final move.
    #[test]
    fn named_arranger_orders_every_owners_batch_into_its_owners_library() {
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        let mut cards = Vec::new();
        for (cid, owner) in [(741, 1), (742, 1), (743, 1), (744, 2), (745, 2), (746, 2)] {
            cards.push(create_object(
                &mut state,
                CardId(cid),
                PlayerId(owner),
                format!("Library Card {cid}"),
                Zone::Library,
            ));
        }
        let (p1_a, p1_b, p1_deep) = (cards[0], cards[1], cards[2]);
        let (p2_a, p2_b, p2_deep) = (cards[3], cards[4], cards[5]);
        state.players[1].library = im::vector![p1_deep, p1_a, p1_b];
        state.players[2].library = im::vector![p2_deep, p2_a, p2_b];
        open_owner_library_arrangement(
            &mut state,
            vec![
                (PlayerId(1), vec![p1_a, p1_b]),
                (PlayerId(2), vec![p2_a, p2_b]),
            ],
            Some(PlayerId(0)),
            ObjectId(904),
            LibraryPosition::Top,
            false,
            None,
        );
        let arranger_of = |state: &GameState| match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                mass_library_order: Some(batch),
                ..
            } => (*player, batch.owner, batch.arranger),
            other => panic!("expected an arrangement prompt, got {other:?}"),
        };
        assert_eq!(
            arranger_of(&state),
            (PlayerId(0), PlayerId(1), Some(PlayerId(0)))
        );

        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![p1_b, p1_a],
            },
        )
        .expect("P0 arranges P1's batch");
        assert_eq!(
            arranger_of(&state),
            (PlayerId(0), PlayerId(2), Some(PlayerId(0))),
            "P0 arranges the queued batch too"
        );
        assert_eq!(
            library_ids(&state, PlayerId(1)),
            vec![p1_deep, p1_a, p1_b],
            "CR 101.4: nothing moves before the last batch is arranged"
        );

        let completed = apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![p2_b, p2_a],
            },
        )
        .expect("P0 arranges P2's batch");
        assert_eq!(library_ids(&state, PlayerId(1)), vec![p1_b, p1_a, p1_deep]);
        assert_eq!(library_ids(&state, PlayerId(2)), vec![p2_b, p2_a, p2_deep]);
        assert_eq!(put_at_library_position_resolutions(&completed.events), 1);
        assert!(state.pending_mass_library_order_choice.is_none());
    }

    /// Build an Exhume-shaped ability: `Effect::ChangeZone` Graveyard →
    /// Battlefield with a `Typed{Creature}` target carrying the post-fix
    /// owner constraint `Owned{ScopedPlayer}` + `InZone Graveyard`, and
    /// `player_scope: All`. Issue #488 regression scaffold.
    fn make_exhume_ability(source_id: ObjectId, controller: PlayerId) -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![crate::types::ability::TypeFilter::Creature],
                    controller: None,
                    properties: vec![
                        FilterProp::Owned {
                            controller: ControllerRef::ScopedPlayer,
                        },
                        FilterProp::InZone {
                            zone: Zone::Graveyard,
                        },
                    ],
                }),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            source_id,
            controller,
        );
        ability.player_scope = Some(PlayerFilter::All);
        ability
    }

    /// Place a `Creature` card into `owner`'s graveyard and return its id.
    fn creature_in_graveyard(state: &mut GameState, cid: u64, owner: PlayerId) -> ObjectId {
        let id = create_object(
            state,
            CardId(cid),
            owner,
            format!("Creature {cid}"),
            Zone::Graveyard,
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

    /// Issue #488: Exhume must offer each iterated player ONLY the creatures in
    /// that player's own graveyard — never another player's. Drives the
    /// `player_scope` iteration through `resolve_ability_chain` and the
    /// `EffectZoneChoice` continuation chain.
    #[test]
    fn exhume_each_player_picks_from_own_graveyard() {
        let mut state = GameState::new_two_player(42);
        // Two creatures per player so the choice prompt fires (a single
        // eligible card auto-resolves without a prompt).
        let p0_a = creature_in_graveyard(&mut state, 1, PlayerId(0));
        let p0_b = creature_in_graveyard(&mut state, 2, PlayerId(0));
        let p1_a = creature_in_graveyard(&mut state, 3, PlayerId(1));
        let p1_b = creature_in_graveyard(&mut state, 4, PlayerId(1));

        let ability = make_exhume_ability(ObjectId(900), PlayerId(0));
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // First APNAP iteration: the active player is offered ONLY their own
        // graveyard creatures.
        let first_player = match &state.waiting_for {
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                let mut sorted = cards.clone();
                sorted.sort_by_key(|o| o.0);
                if *player == PlayerId(0) {
                    let mut expect = vec![p0_a, p0_b];
                    expect.sort_by_key(|o| o.0);
                    assert_eq!(sorted, expect, "P0 must see only P0's graveyard");
                } else {
                    let mut expect = vec![p1_a, p1_b];
                    expect.sort_by_key(|o| o.0);
                    assert_eq!(sorted, expect, "P1 must see only P1's graveyard");
                }
                *player
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        };

        // Resolve the first player's choice; continuation advances to the
        // second player, who must see only THEIR graveyard.
        let first_pick = if first_player == PlayerId(0) {
            p0_a
        } else {
            p1_a
        };
        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::SelectCards {
                cards: vec![first_pick],
            },
        )
        .unwrap();

        let second_player = match &state.waiting_for {
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                assert_ne!(
                    *player, first_player,
                    "second iteration is the other player"
                );
                let mut sorted = cards.clone();
                sorted.sort_by_key(|o| o.0);
                if *player == PlayerId(0) {
                    let mut expect = vec![p0_a, p0_b];
                    expect.sort_by_key(|o| o.0);
                    assert_eq!(sorted, expect, "P0 must see only P0's graveyard");
                } else {
                    let mut expect = vec![p1_a, p1_b];
                    expect.sort_by_key(|o| o.0);
                    assert_eq!(sorted, expect, "P1 must see only P1's graveyard");
                }
                *player
            }
            other => panic!("expected second EffectZoneChoice, got {other:?}"),
        };

        let second_pick = if second_player == PlayerId(0) {
            p0_a
        } else {
            p1_a
        };
        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::SelectCards {
                cards: vec![second_pick],
            },
        )
        .unwrap();

        // Both chosen creatures are on the battlefield under their owners.
        assert_eq!(
            state.objects.get(&first_pick).unwrap().zone,
            Zone::Battlefield
        );
        assert_eq!(
            state.objects.get(&second_pick).unwrap().zone,
            Zone::Battlefield
        );
        assert_eq!(state.objects.get(&p0_a).unwrap().owner, PlayerId(0));
        assert_eq!(state.objects.get(&p1_a).unwrap().owner, PlayerId(1));
    }

    /// `EffectZoneChoice` must carry and apply `conditional_enter_with_counters`
    /// when the player selects cards via `SelectCards` — the resolution-choice
    /// path that previously dropped the Winter Soldier Hero counter rider.
    #[test]
    fn effect_zone_choice_applies_conditional_enter_with_counters_per_selected_card() {
        let mut state = GameState::new_two_player(42);
        let hero = creature_in_graveyard(&mut state, 1, PlayerId(0));
        state
            .objects
            .get_mut(&hero)
            .unwrap()
            .card_types
            .subtypes
            .push("Hero".to_string());
        let soldier = creature_in_graveyard(&mut state, 2, PlayerId(0));

        let hero_filter = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Subtype("Hero".into())],
            controller: None,
            properties: vec![],
        });
        let conditional = vec![(
            hero_filter,
            CounterType::Plus1Plus1,
            QuantityExpr::Fixed { value: 1 },
        )];

        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: Some(ControllerRef::You),
                    properties: vec![FilterProp::InZone {
                        zone: Zone::Graveyard,
                    }],
                }),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: conditional,
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.multi_target = Some(MultiTargetSpec::unlimited(0));
        ability.target_choice_timing = TargetChoiceTiming::Resolution;

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                conditional_enter_with_counters: carried,
                cards,
                ..
            } => {
                assert_eq!(
                    carried.len(),
                    1,
                    "conditional rider must survive the EffectZoneChoice round-trip"
                );
                assert!(cards.contains(&hero));
                assert!(cards.contains(&soldier));
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }

        // Production resolution pops the stack entry into resolving_stack_entry
        // before EffectZoneChoice pauses; conditional counter evaluation must
        // read the ability from there, not the live stack.
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(101),
            controller: PlayerId(0),
            source_id: ObjectId(100),
            kind: StackEntryKind::TriggeredAbility {
                source_id: ObjectId(100),
                ability: Box::new(ability.clone()),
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

        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![hero, soldier],
            },
        )
        .unwrap();

        assert_eq!(state.objects[&hero].zone, Zone::Battlefield);
        assert_eq!(state.objects[&soldier].zone, Zone::Battlefield);
        assert_eq!(
            state
                .objects
                .get(&hero)
                .unwrap()
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            1,
            "Hero must enter with the conditional +1/+1 counter"
        );
        assert_eq!(
            state
                .objects
                .get(&soldier)
                .unwrap()
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            0,
            "non-Hero must not receive the conditional counter"
        );
    }

    /// CR 603.6a + CR 614.12: `drain_pending_change_zone_iteration` applies each
    /// remaining member's own carried entry (resolved before the event's first
    /// member moved) — it neither reuses one member's vector for every member nor
    /// recomputes. The carried values are constructed and card-independent.
    /// REVERT: applying `remaining[0]`'s entry to every member gives the Soldier
    /// a counter; recomputing in the drain (no resolving ability, no base
    /// counters) gives the Hero none.
    #[test]
    fn pending_change_zone_drain_applies_each_members_carried_entry() {
        let mut state = GameState::new_two_player(42);
        let hero = creature_in_graveyard(&mut state, 1, PlayerId(0));
        let soldier = creature_in_graveyard(&mut state, 2, PlayerId(0));

        let logical_zone_change_group = crate::game::triggers::allocate_logical_zone_change_group(
            &mut state,
            &ZoneChangeAnnouncement::all(&[hero, soldier], Zone::Battlefield),
        );
        state.push_change_zone_iteration(crate::types::game_state::PendingChangeZoneIteration {
            library_reorder: None,
            pending_return_result_producer: None,
            logical_zone_change_group,
            paused_current: None,
            remaining: vec![
                ChangeZoneMemberEntry {
                    object_id: hero,
                    enter_with_counters: vec![(CounterType::Plus1Plus1, 1)],
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                },
                ChangeZoneMemberEntry {
                    object_id: soldier,
                    enter_with_counters: vec![],
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                },
            ],
            source_id: ObjectId(100),
            controller: PlayerId(0),
            performed_by: PlayerId(0),
            origin: Some(Zone::Graveyard),
            destination: Zone::Battlefield,
            enter_transformed: false,
            enters_under_player: None,
            duration: None,
            track_exiled_by_source: false,
            face_down_in_exile: crate::types::ability::ExileConcealment::Public,
            moved_count: None,
            face_down_profile: None,
            with_entry_effect: None,
            host_restriction: None,
            library_placement: None,
            library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
            enter_attached_to: None,
            effect_kind: EffectKind::ChangeZone,
        });
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let mut events = Vec::new();
        crate::game::effects::drain_pending_continuation(&mut state, &mut events);

        assert_eq!(state.objects[&hero].zone, Zone::Battlefield);
        assert_eq!(state.objects[&soldier].zone, Zone::Battlefield);
        assert_eq!(
            state.objects[&hero]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            1,
            "the Hero must enter with its own carried counter"
        );
        assert_eq!(
            state.objects[&soldier]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            0,
            "the Soldier must not inherit another member's carried counter"
        );
    }

    /// Issue #488 — MANDATORY 3-player coverage. A 2-player test can mask
    /// owner-vs-controller confusion (the wrong fallback might still resolve to
    /// a single default). With three players, each iterated player's
    /// `EffectZoneChoice.cards` must contain ONLY that player's own graveyard
    /// creatures — proving the per-iteration `source.controller` rebind drives
    /// `ScopedPlayer` correctly.
    #[test]
    fn exhume_three_players_each_scoped_to_own_graveyard() {
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        // Two creatures per player so every iteration prompts a choice.
        let p0: Vec<ObjectId> = vec![
            creature_in_graveyard(&mut state, 1, PlayerId(0)),
            creature_in_graveyard(&mut state, 2, PlayerId(0)),
        ];
        let p1: Vec<ObjectId> = vec![
            creature_in_graveyard(&mut state, 3, PlayerId(1)),
            creature_in_graveyard(&mut state, 4, PlayerId(1)),
        ];
        let p2: Vec<ObjectId> = vec![
            creature_in_graveyard(&mut state, 5, PlayerId(2)),
            creature_in_graveyard(&mut state, 6, PlayerId(2)),
        ];
        let own_set = |pid: PlayerId| -> Vec<ObjectId> {
            let mut v = match pid {
                PlayerId(0) => p0.clone(),
                PlayerId(1) => p1.clone(),
                _ => p2.clone(),
            };
            v.sort_by_key(|o| o.0);
            v
        };

        // Exhume controlled by P1 — proves APNAP anchoring and scoping are
        // independent of the caster.
        let ability = make_exhume_ability(ObjectId(900), PlayerId(1));
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        let mut seen = Vec::new();
        for _ in 0..3 {
            let (player, pick) = match &state.waiting_for {
                WaitingFor::EffectZoneChoice { player, cards, .. } => {
                    let mut sorted = cards.clone();
                    sorted.sort_by_key(|o| o.0);
                    assert_eq!(
                        sorted,
                        own_set(*player),
                        "player {player:?} must be offered only their own graveyard"
                    );
                    (*player, cards[0])
                }
                other => panic!("expected EffectZoneChoice, got {other:?}"),
            };
            assert!(!seen.contains(&player), "each player iterated exactly once");
            seen.push(player);
            crate::game::engine::apply_as_current(
                &mut state,
                crate::types::actions::GameAction::SelectCards { cards: vec![pick] },
            )
            .unwrap();
        }
        assert_eq!(seen.len(), 3, "all three players iterated");
    }

    /// CR 603.10a / Academy Rector class: LTB self-exile triggers fire after the
    /// source has moved to the graveyard. The parsed effect is
    /// `ChangeZone { origin: None, destination: Exile, target: ParentTarget }`
    /// with empty `ability.targets`; the resolver must treat `ParentTarget` as
    /// a self-reference to `ability.source_id` and move from the current
    /// (graveyard) zone.
    #[test]
    fn ltb_parent_target_self_exile_from_graveyard() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Academy Rector".to_string(),
            Zone::Graveyard,
        );

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Exile,
                target: TargetFilter::ParentTarget,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            obj_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!state.players[0].graveyard.contains(&obj_id));
        assert_eq!(state.objects[&obj_id].zone, Zone::Exile);
    }

    /// CR 400.7: Regenerations Restored sacrificed before its own trigger
    /// resolves — "exile it" infers the source, which is now a new object in the
    /// graveyard. The move does nothing: no zone scan, no failure flag, and the
    /// effect still reports that it resolved.
    #[test]
    fn unresolved_parent_target_with_departed_source_moves_nothing() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Regenerations Restored".to_string(),
            Zone::Battlefield,
        );
        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: None,
                destination: Zone::Exile,
                target: TargetFilter::ParentTarget,
                owner_library: false,
                library_shuffle: Default::default(),
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            obj_id,
            PlayerId(0),
        );
        ability.trigger_source = Some(crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&obj_id],
        ));
        let mut setup = Vec::new();
        crate::game::zones::move_to_zone(&mut state, obj_id, Zone::Graveyard, &mut setup);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&obj_id].zone, Zone::Graveyard);
        assert!(!state.cost_payment_failed_flag);
        assert!(events
            .iter()
            .any(|event| matches!(event, GameEvent::EffectResolved { .. })));
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::ZoneChanged { .. })));
    }

    /// CR 603.10a / Bronzehide Lion class: LTB self-return triggers where the
    /// source returns to the battlefield (typically under some constraint) must
    /// find the source in the graveyard and move it back.
    #[test]
    fn ltb_parent_target_self_return_to_battlefield_from_graveyard() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bronzehide Lion".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .base_card_types
            .core_types
            .push(CoreType::Creature);

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Battlefield,
                target: TargetFilter::ParentTarget,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            obj_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.battlefield.contains(&obj_id));
        assert!(!state.players[0].graveyard.contains(&obj_id));
    }

    /// End-to-end Academy Rector-style pipeline: dies on battlefield → LTB
    /// trigger fires → resolves from graveyard → source ends up in exile.
    #[test]
    fn ltb_parent_target_self_exile_pipeline() {
        use crate::game::stack::resolve_top;
        use crate::game::triggers::process_triggers;
        use crate::types::ability::{AbilityDefinition, AbilityKind, TriggerDefinition};
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Academy Rector".to_string(),
            Zone::Battlefield,
        );

        let mut trigger = TriggerDefinition::new(TriggerMode::ChangesZone);
        trigger.origin = Some(Zone::Battlefield);
        trigger.destination = Some(Zone::Graveyard);
        trigger.valid_card = Some(TargetFilter::SelfRef);
        trigger.trigger_zones = vec![Zone::Graveyard];
        trigger.execute = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Exile,
                target: TargetFilter::ParentTarget,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        )));
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .trigger_definitions
            .push(trigger);

        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, obj_id, Zone::Graveyard, &mut events);
        assert!(state.players[0].graveyard.contains(&obj_id));

        process_triggers(&mut state, &events);
        assert_eq!(state.stack.len(), 1, "LTB trigger did not reach the stack");

        let mut resolve_events = Vec::new();
        resolve_top(&mut state, &mut resolve_events);
        assert_eq!(
            state.objects[&obj_id].zone,
            Zone::Exile,
            "Academy Rector should be in exile"
        );
        assert!(!state.players[0].graveyard.contains(&obj_id));
    }

    // === Issue #448: "enters tapped" observer triggers (CR 603.6a + CR 110.5b) ===
    //
    // Amulet of Vigor ("Whenever a permanent you control enters tapped, untap
    // it.") is an *observer* trigger: its `valid_card` matches any permanent the
    // controller owns, so the entering permanent differs from the ability
    // source. The `ZoneChangeObjectIsTapped` condition must read the entering
    // permanent named by the `ZoneChanged` event — NOT the (untapped) Amulet.
    //
    // These tests drive the real pipeline: `resolve()` performs the ChangeZone
    // effect (tapping the entering permanent and emitting a real `ZoneChanged`
    // event), then `process_triggers` scans the battlefield for matching
    // observer triggers and stacks them. On pre-fix `main`, the buggy
    // `SourceIsTapped` condition reads the untapped Amulet → trigger never
    // fires → these tests fail.

    /// Build an Amulet of Vigor-style observer trigger: "Whenever a permanent
    /// you control enters tapped, untap it." Mirrors the parsed card-data
    /// shape (`valid_card: Typed[Permanent] controller You`,
    /// `condition: ZoneChangeObjectIsTapped`, `execute: Untap{TriggeringSource}`).
    fn amulet_of_vigor_trigger() -> crate::types::ability::TriggerDefinition {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, ControllerRef, TriggerCondition, TriggerDefinition,
            TypedFilter,
        };
        use crate::types::triggers::TriggerMode;

        let mut trigger = TriggerDefinition::new(TriggerMode::ChangesZone);
        trigger.destination = Some(Zone::Battlefield);
        trigger.trigger_zones = vec![Zone::Battlefield];
        trigger.valid_card = Some(TargetFilter::Typed(
            TypedFilter::permanent().controller(ControllerRef::You),
        ));
        trigger.condition = Some(TriggerCondition::ZoneChangeObjectIsTapped);
        trigger.execute = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::SetTapState {
                target: TargetFilter::TriggeringSource,
                scope: EffectScope::Single,
                state: TapStateChange::Untap,
            },
        )));
        trigger
    }

    /// Move a freshly created hand permanent onto the battlefield through the
    /// real ChangeZone resolution path, with `enter_tapped` controlling the
    /// post-ETB tapped state. Returns the emitted events (carrying the real
    /// `ZoneChanged` event) for `process_triggers`.
    fn enter_permanent_via_change_zone(
        state: &mut GameState,
        obj_id: ObjectId,
        enter_tapped: bool,
    ) -> Vec<GameEvent> {
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Hand),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: Some(ControllerRef::You),
                enter_tapped: crate::types::zones::EtbTapState::from_legacy_bool(enter_tapped),
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(999),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(state, &ability, &mut events).unwrap();
        events
    }

    /// Issue #448: Amulet of Vigor untaps a *different* permanent that enters
    /// tapped. Two distinct objects (Amulet ≠ Lotus Field). Pre-fix `main`
    /// reads `obj.tapped` on the untapped Amulet → condition false → no trigger.
    #[test]
    fn amulet_of_vigor_untaps_permanent_entering_tapped() {
        use crate::game::stack::resolve_top;
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);

        // Amulet of Vigor on the battlefield, untapped artifact.
        let amulet = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Amulet of Vigor".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&amulet).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.tapped = false;
            obj.trigger_definitions.push(amulet_of_vigor_trigger());
        }

        // Lotus Field in hand — a distinct land that will enter tapped.
        let land = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Lotus Field".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        let _events = enter_permanent_via_change_zone(&mut state, land, true);
        assert!(
            state.objects[&land].tapped,
            "land must enter tapped (enter_tapped replacement applied)"
        );

        let mut trigger_events = Vec::new();
        let _ =
            crate::game::triggers::drain_deferred_trigger_queue(&mut state, &mut trigger_events);
        assert_eq!(
            state.stack.len(),
            1,
            "Amulet of Vigor's trigger must fire when a different permanent enters tapped"
        );
        assert_eq!(
            state.stack.back().unwrap().source_id,
            amulet,
            "the stacked trigger must be Amulet of Vigor's"
        );

        let mut resolve_events = Vec::new();
        resolve_top(&mut state, &mut resolve_events);
        assert!(
            !state.objects[&land].tapped,
            "Amulet of Vigor should have untapped the entering land"
        );
    }

    /// Issue #448 negative control: a permanent entering *untapped* must NOT
    /// fire Amulet of Vigor's trigger — the `ZoneChangeObjectIsTapped`
    /// condition genuinely gates on the entering object's tapped state.
    #[test]
    fn amulet_of_vigor_ignores_permanent_entering_untapped() {
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        let amulet = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Amulet of Vigor".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&amulet).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.tapped = false;
            obj.trigger_definitions.push(amulet_of_vigor_trigger());
        }
        let land = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Untapped Land".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        let _events = enter_permanent_via_change_zone(&mut state, land, false);
        assert!(!state.objects[&land].tapped, "land entered untapped");

        let mut trigger_events = Vec::new();
        let _ =
            crate::game::triggers::drain_deferred_trigger_queue(&mut state, &mut trigger_events);
        assert!(
            state.stack.is_empty(),
            "a permanent entering untapped must not fire Amulet of Vigor"
        );
    }

    /// Issue #448 (the exact Discord report): two Amulet of Vigor in play, one
    /// permanent enters tapped — both Amulets must trigger (CR 603.3: each
    /// triggered ability is placed on the stack independently).
    #[test]
    fn two_amulets_of_vigor_both_trigger() {
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        for cid in [CardId(1), CardId(2)] {
            let amulet = create_object(
                &mut state,
                cid,
                PlayerId(0),
                "Amulet of Vigor".to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&amulet).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.tapped = false;
            obj.trigger_definitions.push(amulet_of_vigor_trigger());
        }
        let land = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Lotus Field".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        let _events = enter_permanent_via_change_zone(&mut state, land, true);
        let mut trigger_events = Vec::new();
        let _ =
            crate::game::triggers::drain_deferred_trigger_queue(&mut state, &mut trigger_events);
        // CR 603.3b (#531): controller has 2 simultaneous triggers — drain
        // the OrderTriggers prompt with identity order.
        crate::game::triggers::drain_order_triggers_with_identity(&mut state);
        assert_eq!(
            state.stack.len(),
            2,
            "CR 603.3: both Amulet of Vigor copies must place a triggered ability on the stack"
        );
    }

    /// Issue #448 sibling class: Charismatic Conqueror's `Not(ZoneChangeObjectIsTapped)`
    /// observer trigger fires when an opponent's permanent enters *untapped*.
    #[test]
    fn charismatic_conqueror_triggers_on_opponent_untapped_etb() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, ControllerRef, TriggerCondition, TriggerDefinition,
            TypedFilter,
        };
        use crate::types::card_type::CoreType;
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);

        // Charismatic Conqueror under PlayerId(0).
        let conqueror = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Charismatic Conqueror".to_string(),
            Zone::Battlefield,
        );
        {
            let mut trigger = TriggerDefinition::new(TriggerMode::ChangesZone);
            trigger.destination = Some(Zone::Battlefield);
            trigger.trigger_zones = vec![Zone::Battlefield];
            // "a permanent ... under an opponent's control"
            trigger.valid_card = Some(TargetFilter::Typed(
                TypedFilter::permanent().controller(ControllerRef::Opponent),
            ));
            // "enters untapped" → Not(ZoneChangeObjectIsTapped)
            trigger.condition = Some(TriggerCondition::Not {
                condition: Box::new(TriggerCondition::ZoneChangeObjectIsTapped),
            });
            trigger.execute = Some(Box::new(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::SetTapState {
                    target: TargetFilter::TriggeringSource,
                    scope: EffectScope::Single,
                    state: TapStateChange::Untap,
                },
            )));
            let obj = state.objects.get_mut(&conqueror).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.trigger_definitions.push(trigger);
        }

        // An opponent's (PlayerId(1)) creature enters the battlefield untapped.
        let opp_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Creature".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&opp_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Hand),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: Some(ControllerRef::You),
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(opp_creature)],
            ObjectId(999),
            PlayerId(1),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(
            !state.objects[&opp_creature].tapped,
            "opponent creature entered untapped"
        );

        let mut trigger_events = Vec::new();
        let _ =
            crate::game::triggers::drain_deferred_trigger_queue(&mut state, &mut trigger_events);
        assert_eq!(
            state.stack.len(),
            1,
            "Charismatic Conqueror must trigger on an opponent's permanent entering untapped"
        );
        assert_eq!(
            state.stack.back().unwrap().source_id,
            conqueror,
            "the stacked trigger must be Charismatic Conqueror's"
        );
    }

    /// CR 400.6 + CR 608.2c: `ChangeZoneAll` must set `last_effect_count` to
    /// the number of objects moved so downstream sub-abilities referring to
    /// "that many" (via `QuantityRef::EventContextAmount`) resolve correctly.
    /// Whirlpool Drake class: "shuffle the cards from your hand into your
    /// library, then draw that many cards."
    #[test]
    fn change_zone_all_records_moved_count_for_event_context_amount() {
        let mut state = GameState::new_two_player(42);
        // Put three cards in player 0's hand.
        let h1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card A".into(),
            Zone::Hand,
        );
        let h2 = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Card B".into(),
            Zone::Hand,
        );
        let h3 = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Card C".into(),
            Zone::Hand,
        );
        // Opponent's hand — must NOT be moved (filter is Controller).
        let opp_hand = create_object(
            &mut state,
            CardId(4),
            PlayerId(1),
            "Opponent Card".into(),
            Zone::Hand,
        );

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Hand),
                destination: Zone::Library,
                target: TargetFilter::Controller,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(500),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();

        // All three controller's cards moved to library; opponent's card untouched.
        for id in [h1, h2, h3] {
            assert_eq!(state.objects[&id].zone, Zone::Library);
        }
        assert_eq!(state.objects[&opp_hand].zone, Zone::Hand);
        assert_eq!(
            state.last_effect_count,
            Some(3),
            "ChangeZoneAll must record moved-object count for EventContextAmount consumers"
        );
    }

    /// CR 608.2c: A *targeted* multi-object `ChangeZone` must set
    /// `last_effect_count` to the number of objects it moved, exactly like the
    /// mass `resolve_all` path and the single-object branches — so a chained
    /// "that many" sub-ability (`QuantityRef::EventContextAmount`) resolves
    /// correctly. Vengeful Regrowth class: "Return up to three target land cards
    /// from your graveyard to the battlefield tapped. Create that many ...
    /// tokens." (Regression: this path previously left `last_effect_count`
    /// unstamped, so "that many" read a stale count — issue #1093.)
    #[test]
    fn targeted_multi_change_zone_records_moved_count_for_event_context_amount() {
        let mut state = GameState::new_two_player(42);
        let g1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Land A".into(),
            Zone::Graveyard,
        );
        let g2 = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Land B".into(),
            Zone::Graveyard,
        );
        // A stale prior count must not survive: the targeted move overwrites it.
        state.last_effect_count = Some(99);

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Tapped,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(g1), TargetRef::Object(g2)],
            ObjectId(500),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.battlefield.contains(&g1));
        assert!(state.battlefield.contains(&g2));
        assert_eq!(
            state.last_effect_count,
            Some(2),
            "targeted multi-object ChangeZone must record moved-object count for \
             EventContextAmount consumers (Vengeful Regrowth 'create that many')"
        );
    }

    /// CR 110.2a + CR 400.7: Mass graveyard-to-battlefield effects that state
    /// "under your control" must override the default controller for every
    /// entering permanent, including cards owned by opponents. Rise of the Dark
    /// Realms class: "Return all creature cards from all graveyards to the
    /// battlefield under your control."
    #[test]
    fn change_zone_all_graveyard_to_battlefield_enters_under_controller() {
        let mut state = GameState::new_two_player(42);
        let caster_creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Caster Corpse".into(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&caster_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let opponent_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Corpse".into(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&opponent_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let opponent_noncreature = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Opponent Spell".into(),
            Zone::Graveyard,
        );

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::Typed(TypedFilter::creature()),
                enters_under: Some(ControllerRef::You),
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        for id in [caster_creature, opponent_creature] {
            let obj = &state.objects[&id];
            assert_eq!(obj.zone, Zone::Battlefield);
            assert_eq!(
                obj.controller,
                PlayerId(0),
                "returned creature {id:?} should enter under the spell controller"
            );
        }
        assert_eq!(state.objects[&opponent_noncreature].zone, Zone::Graveyard);
    }

    /// CR 110.2a: `ChangeZoneAll.enters_under` currently supports only
    /// `ControllerRef::You`; unsupported variants must strict-fail before any
    /// member moves, matching the single-object `ChangeZone` resolver.
    #[test]
    fn change_zone_all_strict_fails_on_unsupported_enters_under_controller_ref() {
        let mut state = GameState::new_two_player(42);
        let opponent_creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opponent Corpse".into(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&opponent_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::Typed(TypedFilter::creature()),
                enters_under: Some(ControllerRef::Opponent),
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        let err = resolve_all(&mut state, &ability, &mut events)
            .expect_err("unsupported ControllerRef must strict-fail");
        let msg = err.to_string();
        assert!(
            msg.contains("CR 110.2a"),
            "error must cite CR 110.2a, got {msg}"
        );
        assert!(
            msg.contains("ChangeZoneAll") && msg.contains("Opponent"),
            "error must name the effect and offending variant, got {msg}"
        );
        assert_eq!(state.objects[&opponent_creature].zone, Zone::Graveyard);
    }

    /// CR 400.7 + CR 701.23 + CR 701.24: Multi-zone same-name exile.
    /// Exercises the Deadly Cover-Up "search [player]'s graveyard, hand, and
    /// library for any number of cards with that name and exile them" branch.
    /// Verifies (a) cards in all three zones matching the parent target's name
    /// are exiled, (b) cards with different names are untouched, and (c) the
    /// per-resolution hand-exile counter is populated for the downstream
    /// `Draw { count: ExiledFromHandThisResolution }` step.
    #[test]
    fn change_zone_all_multi_zone_same_name_as_parent_target_exiles_and_counts_hand() {
        use crate::types::ability::FilterProp;
        let mut state = GameState::new_two_player(42);

        // Parent target: a "Grizzly Bears" card already exiled by a prior step
        // (its name persists via lki_cache; we model it as still in Exile here).
        let seed = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Exile,
        );

        // Matching cards in three zones owned by player 1.
        let bear_gy = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Graveyard,
        );
        let bear_hand1 = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Hand,
        );
        let bear_hand2 = create_object(
            &mut state,
            CardId(4),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Hand,
        );
        let bear_lib = create_object(
            &mut state,
            CardId(5),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Library,
        );
        let caster_bear_hand = create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Hand,
        );

        // Distractor: a card in the graveyard with a different name. Must not exile.
        let other_gy = create_object(
            &mut state,
            CardId(6),
            PlayerId(1),
            "Llanowar Elves".to_string(),
            Zone::Graveyard,
        );

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: None,
                destination: Zone::Exile,
                target: TargetFilter::Typed(
                    crate::types::ability::TypedFilter::default()
                        .controller(ControllerRef::ParentTargetController)
                        .properties(vec![
                            FilterProp::InAnyZone {
                                zones: vec![Zone::Graveyard, Zone::Hand, Zone::Library],
                            },
                            FilterProp::SameNameAsParentTarget,
                        ]),
                ),
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            // Parent target supplies the "that name" referent.
            vec![TargetRef::Object(seed)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        state.exiled_from_hand_this_resolution = 0;
        resolve_all(&mut state, &ability, &mut events).unwrap();

        // All four matching bears now in exile.
        for &id in &[bear_gy, bear_hand1, bear_hand2, bear_lib] {
            assert_eq!(
                state.objects[&id].zone,
                Zone::Exile,
                "matching bear {id:?} must be exiled"
            );
        }
        // Distractor untouched.
        assert_eq!(state.objects[&other_gy].zone, Zone::Graveyard);
        assert_eq!(
            state.objects[&caster_bear_hand].zone,
            Zone::Hand,
            "same-name cards outside the searched player's zones must stay put"
        );

        // Per-resolution counter equals the number of cards exiled FROM HAND only.
        assert_eq!(
            state.exiled_from_hand_this_resolution, 2,
            "exactly two hand-origin exiles must be recorded for downstream Draw"
        );

        // Total moved across all zones is 4 (two from hand + one each from GY/Lib).
        assert_eq!(state.last_effect_count, Some(4));
    }

    /// CR 400.7 + CR 701.23 + CR 108.3: Surgical Extraction-class search uses
    /// `ParentTargetOwner` (owner axis) rather than controller axis.
    #[test]
    fn change_zone_all_multi_zone_same_name_parent_target_owner_exiles() {
        use crate::types::ability::FilterProp;
        let mut state = GameState::new_two_player(42);

        let seed = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Lightning Bolt".to_string(),
            Zone::Graveyard,
        );

        let bolt_gy = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Lightning Bolt".to_string(),
            Zone::Graveyard,
        );
        let bolt_hand = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Lightning Bolt".to_string(),
            Zone::Hand,
        );
        let bolt_lib = create_object(
            &mut state,
            CardId(4),
            PlayerId(1),
            "Lightning Bolt".to_string(),
            Zone::Library,
        );
        let other_gy = create_object(
            &mut state,
            CardId(5),
            PlayerId(1),
            "Counterspell".to_string(),
            Zone::Graveyard,
        );

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: None,
                destination: Zone::Exile,
                target: TargetFilter::Typed(
                    crate::types::ability::TypedFilter::default()
                        .controller(ControllerRef::ParentTargetOwner)
                        .properties(vec![
                            FilterProp::InAnyZone {
                                zones: vec![Zone::Graveyard, Zone::Hand, Zone::Library],
                            },
                            FilterProp::SameNameAsParentTarget,
                        ]),
                ),
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![TargetRef::Object(seed)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();

        for &id in &[seed, bolt_gy, bolt_hand, bolt_lib] {
            assert_eq!(
                state.objects[&id].zone,
                Zone::Exile,
                "matching Lightning Bolt {id:?} must be exiled"
            );
        }
        assert_eq!(state.objects[&other_gy].zone, Zone::Graveyard);
    }

    /// CR 701.59c + CR 601.2f: End-to-end cascade for Deadly Cover-Up with
    /// evidence paid. Chains DestroyAll → (conditional on AdditionalCostPaid)
    /// exile seed from opponent's graveyard → multi-zone same-name exile →
    /// Draw N where N = `exiled_from_hand_this_resolution`. Verifies:
    ///   (a) When evidence is NOT paid, the cascade is skipped — only DestroyAll
    ///       runs, hand-exile counter stays 0, controller draws 0 cards.
    ///   (b) When evidence IS paid, the full cascade runs: seed exiled, matching
    ///       cards exiled across all three zones, hand-exile counter populated,
    ///       Draw consumes that counter value.
    /// This is the plan's acceptance bar for the Draw-counter integration.
    #[test]
    fn deadly_cover_up_full_cascade_with_and_without_evidence() {
        use crate::game::effects::resolve_ability_chain;
        use crate::types::ability::{
            AbilityCondition, FilterProp, QuantityExpr, QuantityRef, SpellContext, TypedFilter,
        };
        use crate::types::card_type::CoreType;

        for evidence_paid in [false, true] {
            let mut state = GameState::new_two_player(42);

            // Battlefield creature (destroyed by DestroyAll either way).
            let bf_creature = create_object(
                &mut state,
                CardId(10),
                PlayerId(1),
                "Llanowar Elves".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&bf_creature)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);

            // Seed creature already in opponent's graveyard.
            let seed = create_object(
                &mut state,
                CardId(20),
                PlayerId(1),
                "Grizzly Bears".to_string(),
                Zone::Graveyard,
            );

            // Matching cards: two in hand, one in library, one in graveyard.
            let _hand1 = create_object(
                &mut state,
                CardId(21),
                PlayerId(1),
                "Grizzly Bears".to_string(),
                Zone::Hand,
            );
            let _hand2 = create_object(
                &mut state,
                CardId(22),
                PlayerId(1),
                "Grizzly Bears".to_string(),
                Zone::Hand,
            );
            let _lib = create_object(
                &mut state,
                CardId(23),
                PlayerId(1),
                "Grizzly Bears".to_string(),
                Zone::Library,
            );
            let _gy2 = create_object(
                &mut state,
                CardId(24),
                PlayerId(1),
                "Grizzly Bears".to_string(),
                Zone::Graveyard,
            );

            // Give P0 a library to draw from.
            for i in 0..5 {
                create_object(
                    &mut state,
                    CardId(100 + i),
                    PlayerId(0),
                    "Library Card".to_string(),
                    Zone::Library,
                );
            }

            // Build the cascade (deepest first):
            //   Draw { count: ExiledFromHandThisResolution }
            let draw = ResolvedAbility::new(
                Effect::Draw {
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::ExiledFromHandThisResolution,
                    },
                    target: TargetFilter::Controller,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            );
            //   Multi-zone same-name exile → Draw
            let multi_zone = ResolvedAbility::new(
                Effect::ChangeZoneAll {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    origin: None,
                    destination: Zone::Exile,
                    target: TargetFilter::Typed(TypedFilter::default().properties(vec![
                        FilterProp::InAnyZone {
                            zones: vec![Zone::Graveyard, Zone::Hand, Zone::Library],
                        },
                        FilterProp::SameNameAsParentTarget,
                    ])),
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    library_position: None,
                    library_shuffle: Default::default(),
                    random_order: false,
                    host_restriction: None,
                },
                vec![TargetRef::Object(seed)],
                ObjectId(100),
                PlayerId(0),
            )
            .sub_ability(draw);
            //   Exile seed from opponent's graveyard → multi_zone
            let exile_seed = ResolvedAbility::new(
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: Some(Zone::Graveyard),
                    destination: Zone::Exile,
                    target: TargetFilter::Any,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
                vec![TargetRef::Object(seed)],
                ObjectId(100),
                PlayerId(0),
            )
            .sub_ability(multi_zone)
            .condition(AbilityCondition::additional_cost_paid_any());
            //   Top: DestroyAll → exile_seed
            let top = ResolvedAbility::new(
                Effect::DestroyAll {
                    target: TargetFilter::Typed(TypedFilter::creature()),
                    cant_regenerate: false,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            )
            .sub_ability(exile_seed)
            .context(SpellContext {
                additional_cost_paid: evidence_paid,
                ..SpellContext::default()
            });

            let mut events = Vec::new();
            resolve_ability_chain(&mut state, &top, &mut events, 0).expect("cascade must resolve");

            // DestroyAll always fires.
            assert_eq!(
                state.objects[&bf_creature].zone,
                Zone::Graveyard,
                "battlefield creature must be destroyed regardless of evidence",
            );

            if evidence_paid {
                // Seed exiled from graveyard.
                assert_eq!(state.objects[&seed].zone, Zone::Exile);
                // All four matching bears exiled.
                for id in [_hand1, _hand2, _lib, _gy2] {
                    assert_eq!(
                        state.objects[&id].zone,
                        Zone::Exile,
                        "matching bear {id:?} must be exiled by the cascade",
                    );
                }
                // Hand-exile counter equals 2.
                assert_eq!(state.exiled_from_hand_this_resolution, 2);
                // P0 drew exactly 2 cards (Draw consumed the counter).
                assert_eq!(
                    state.players[0].hand.len(),
                    2,
                    "Draw must pull count from ExiledFromHandThisResolution",
                );
            } else {
                // Cascade skipped: seed still in graveyard, matching bears untouched,
                // counter stayed at 0, no cards drawn.
                assert_eq!(state.objects[&seed].zone, Zone::Graveyard);
                for id in [_hand1, _hand2, _lib, _gy2] {
                    assert_ne!(
                        state.objects[&id].zone,
                        Zone::Exile,
                        "matching bear {id:?} must NOT be exiled without evidence",
                    );
                }
                assert_eq!(state.exiled_from_hand_this_resolution, 0);
                assert_eq!(state.players[0].hand.len(), 0);
            }
        }
    }

    /// CR 701.23b + CR 401.2: A search sub-ability chain ("search your library for X,
    /// put it onto the battlefield, then shuffle") emits ChangeZone with
    /// `origin: Library, target: Any` as a continuation of SearchLibrary. On
    /// fail-to-find, `ability.targets` is empty and the put-step must no-op —
    /// never fall through to a zone-scan (which would treat `Any` as a wildcard
    /// over every library in the game and let the player pick any card, which
    /// is the Ranging Raptors / Rampant Growth / Cultivate fail-to-find bug).
    #[test]
    fn search_fail_to_find_chain_continuation_does_not_scan_libraries() {
        let mut state = GameState::new_two_player(42);

        // Seed both libraries with cards so a fallback zone-scan would have
        // candidates to pull from — proves the guard stops before the scan.
        let p0_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "P0 Library Card".to_string(),
            Zone::Library,
        );
        let p1_card = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "P1 Library Card".to_string(),
            Zone::Library,
        );
        let battlefield_before = state.battlefield.clone();

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Tapped,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![], // Empty targets: search failed to find, no card to put.
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.battlefield, battlefield_before,
            "Fail-to-find put-step must NOT move any library card onto the battlefield"
        );
        assert_eq!(
            state.objects[&p0_card].zone,
            Zone::Library,
            "P0's library card must stay in the library"
        );
        assert_eq!(
            state.objects[&p1_card].zone,
            Zone::Library,
            "P1's library card must not be reachable from a fail-to-find put-step"
        );
        assert!(
            !matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }),
            "Fail-to-find must not prompt an EffectZoneChoice (the bug symptom)"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::EffectResolved {
                    kind: EffectKind::ChangeZone,
                    ..
                }
            )),
            "Fail-to-find put-step must emit EffectResolved so the chain advances to Shuffle"
        );
    }

    /// CR 608.2c + CR 400.7: Sword of Hearth and Home's triggered ability chains
    /// `ChangeZone` (exile target creature) → `SearchLibrary` → `ChangeZone`
    /// (land → battlefield) → `ChangeZoneAll { target: TrackedSet(0) }` (return
    /// the exiled creature). The final step uses the sentinel `TrackedSetId(0)`
    /// emitted by the parser, which `resolve_all` must rebind to the most recent
    /// populated tracked set — otherwise the exiled card is stranded in exile.
    #[test]
    fn change_zone_all_resolves_tracked_set_sentinel_inline() {
        let mut state = GameState::new_two_player(42);
        let exiled = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Exiled Creature".to_string(),
            Zone::Exile,
        );
        // Simulate the upstream exile step having published a tracked set.
        let set_id = TrackedSetId(state.next_tracked_set_id);
        state.next_tracked_set_id += 1;
        state.tracked_object_sets.insert(set_id, vec![exiled]);

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Exile),
                destination: Zone::Battlefield,
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&exiled].zone,
            Zone::Battlefield,
            "Exiled creature must return to the battlefield when TrackedSetId(0) is resolved"
        );
    }

    /// Zimone's Experiment: tracked-set routing must scan the members' actual zone
    /// (library) when `origin` is None (issue #2368).
    #[test]
    fn issue_2368_tracked_set_filtered_scans_library_when_origin_none() {
        let mut state = GameState::new_two_player(42);
        let land = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Library,
        );
        state.objects.get_mut(&land).unwrap().card_types.core_types = vec![CoreType::Land];
        let creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];

        let set_id = TrackedSetId(state.next_tracked_set_id);
        state.next_tracked_set_id += 1;
        state
            .tracked_object_sets
            .insert(set_id, vec![land, creature]);
        state.chain_tracked_set_id = Some(set_id);

        let land_filter = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Land],
            controller: None,
            properties: vec![],
        });
        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: None,
                destination: Zone::Battlefield,
                target: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter: Box::new(land_filter),
                    caused_by: None,
                },
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Tapped,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&land].zone, Zone::Battlefield);
        assert!(state.objects[&land].tapped);
        assert_eq!(state.objects[&creature].zone, Zone::Library);
    }

    #[test]
    fn tracked_set_filtered_with_origin_none_scans_all_member_zones() {
        let mut state = GameState::new_two_player(42);
        let library_land = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Library Land".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&library_land)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Land];
        let graveyard_land = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Graveyard Land".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&graveyard_land)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Land];
        let exiled_creature = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Exiled Creature".to_string(),
            Zone::Exile,
        );
        state
            .objects
            .get_mut(&exiled_creature)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];

        let set_id = TrackedSetId(state.next_tracked_set_id);
        state.next_tracked_set_id += 1;
        state
            .tracked_object_sets
            .insert(set_id, vec![library_land, graveyard_land, exiled_creature]);
        state.chain_tracked_set_id = Some(set_id);

        let land_filter = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Land],
            controller: None,
            properties: vec![],
        });
        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: None,
                destination: Zone::Battlefield,
                target: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter: Box::new(land_filter),
                    caused_by: None,
                },
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&library_land].zone, Zone::Battlefield);
        assert_eq!(state.objects[&graveyard_land].zone, Zone::Battlefield);
        assert_eq!(state.objects[&exiled_creature].zone, Zone::Exile);
    }

    /// CR 708.2a + CR 708.3 + CR 110.2a: Cyber-Controller's mass put-step — "Put
    /// all creature cards milled this way onto the battlefield face down under
    /// your control. They're 2/2 Cyberman artifact creatures." The
    /// `ChangeZoneAll { target: TrackedSetFiltered{creature}, enters_under: You,
    /// face_down_profile: Some(...) }` must move every creature card in the
    /// milled set to the battlefield FACE DOWN under the ability controller
    /// (P0), apply the profile, and leave non-creature cards in the milled zone.
    #[test]
    fn change_zone_all_face_down_under_controller_applies_profile() {
        use crate::types::ability::{ControllerRef, FaceDownProfile, TypeFilter, TypedFilter};

        let mut state = GameState::new_two_player(42);
        // Milled cards live in P1's (the opponent's) graveyard. The ability
        // controller is P0.
        let mut creature_ids = Vec::new();
        for i in 0..2 {
            let id = create_object(
                &mut state,
                CardId(10 + i),
                PlayerId(1),
                format!("Milled Creature {i}"),
                Zone::Graveyard,
            );
            state.objects.get_mut(&id).unwrap().card_types.core_types = vec![CoreType::Creature];
            creature_ids.push(id);
        }
        // A land in the same milled set must NOT move.
        let land = create_object(
            &mut state,
            CardId(20),
            PlayerId(1),
            "Milled Land".to_string(),
            Zone::Graveyard,
        );
        state.objects.get_mut(&land).unwrap().card_types.core_types = vec![CoreType::Land];

        let set_id = TrackedSetId(state.next_tracked_set_id);
        state.next_tracked_set_id += 1;
        let mut milled = creature_ids.clone();
        milled.push(land);
        state.tracked_object_sets.insert(set_id, milled);

        let creature_filter = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: None,
            properties: vec![],
        });
        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter: Box::new(creature_filter),
                    caused_by: None,
                },
                enters_under: Some(ControllerRef::You),
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: Some(FaceDownProfile {
                    power: Some(2),
                    toughness: Some(2),
                    body: crate::types::ability::FaceDownBody::Creature,
                    extra_core_types: vec![CoreType::Artifact],
                    subtypes: vec!["Cyberman".to_string()],
                    ward: None,
                    cause: crate::types::ability::FaceDownCause::Manifest,
                }),
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();

        for id in &creature_ids {
            let obj = &state.objects[id];
            assert_eq!(obj.zone, Zone::Battlefield, "creature card must enter");
            assert!(obj.face_down, "must be face down (CR 708.3)");
            assert_eq!(obj.controller, PlayerId(0), "CR 110.2a: under controller");
            assert_eq!(obj.power(Reader::Outside), Some(2));
            assert_eq!(obj.toughness(Reader::Outside), Some(2));
            assert_eq!(
                obj.card_types.core_types,
                vec![CoreType::Creature, CoreType::Artifact]
            );
            assert_eq!(obj.card_types.subtypes, vec!["Cyberman".to_string()]);
        }
        // The land stays in P1's graveyard.
        assert_eq!(state.objects[&land].zone, Zone::Graveyard);
        assert_eq!(state.objects[&land].owner, PlayerId(1));
    }

    /// CR 701.20b: Tracked-set mass moves without an explicit origin
    /// must scan the tracked objects' actual zone, not the battlefield default.
    /// Zimone-style "revealed this way" cards leave the revealed cards in the
    /// library until the follow-up `ChangeZoneAll` routes them by type.
    #[test]
    fn change_zone_all_tracked_set_without_origin_uses_member_zone() {
        let mut state = GameState::new_two_player(42);
        let land = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Tracked Land".to_string(),
            Zone::Library,
        );
        state.objects.get_mut(&land).unwrap().card_types.core_types = vec![CoreType::Land];
        let creature = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Tracked Creature".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];

        let set_id = TrackedSetId(state.next_tracked_set_id);
        state.next_tracked_set_id += 1;
        state
            .tracked_object_sets
            .insert(set_id, vec![land, creature]);

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: None,
                destination: Zone::Battlefield,
                target: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter: Box::new(TargetFilter::Typed(TypedFilter::land())),
                    caused_by: None,
                },
                enters_under: None,
                enter_tapped: EtbTapState::Tapped,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&land].zone, Zone::Battlefield);
        assert!(state.objects[&land].tapped);
        assert_eq!(state.objects[&creature].zone, Zone::Library);
    }

    /// CR 608.2c: `TrackedSetId(0)` must bind through `chain_tracked_set_id`
    /// before falling back to the globally latest tracked set, matching the
    /// target-filter resolver used by `matches_target_filter`.
    #[test]
    fn change_zone_all_tracked_set_zone_uses_chain_binding() {
        let mut state = GameState::new_two_player(42);
        let chain_land = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Chain Land".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&chain_land)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Land];
        let latest_land = create_object(
            &mut state,
            CardId(21),
            PlayerId(0),
            "Latest Land".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&latest_land)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Land];

        let chain_set = TrackedSetId(5);
        let latest_set = TrackedSetId(9);
        state
            .tracked_object_sets
            .insert(chain_set, vec![chain_land]);
        state
            .tracked_object_sets
            .insert(latest_set, vec![latest_land]);
        state.chain_tracked_set_id = Some(chain_set);

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: None,
                destination: Zone::Battlefield,
                target: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter: Box::new(TargetFilter::Typed(TypedFilter::land())),
                    caused_by: None,
                },
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&chain_land].zone, Zone::Battlefield);
        assert_eq!(state.objects[&latest_land].zone, Zone::Graveyard);
    }

    /// CR 708.2a: An empty milled set (no eligible cards) is a clean no-op.
    #[test]
    fn change_zone_all_face_down_empty_set_noop() {
        use crate::types::ability::{ControllerRef, FaceDownProfile, TypeFilter, TypedFilter};
        let mut state = GameState::new_two_player(42);
        let set_id = TrackedSetId(state.next_tracked_set_id);
        state.next_tracked_set_id += 1;
        state.tracked_object_sets.insert(set_id, vec![]);
        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter: Box::new(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Creature],
                        controller: None,
                        properties: vec![],
                    })),
                    caused_by: None,
                },
                enters_under: Some(ControllerRef::You),
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: Some(FaceDownProfile::vanilla_2_2()),
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        // Empty set → no panic, no moves.
        resolve_all(&mut state, &ability, &mut events).unwrap();
    }

    /// CR 122.1: the single-eligible fast path must evaluate conditional
    /// `enter_with_counters` riders, not only the unconditional base vector.
    #[test]
    fn change_zone_single_eligible_applies_conditional_enter_with_counters() {
        let mut state = GameState::new_two_player(42);
        let hero = creature_in_graveyard(&mut state, 1, PlayerId(0));
        state
            .objects
            .get_mut(&hero)
            .unwrap()
            .card_types
            .subtypes
            .push("Hero".to_string());

        let hero_filter = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Subtype("Hero".into())],
            controller: None,
            properties: vec![],
        });
        let conditional = vec![(
            hero_filter,
            CounterType::Plus1Plus1,
            QuantityExpr::Fixed { value: 1 },
        )];

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: Some(ControllerRef::You),
                    properties: vec![FilterProp::InZone {
                        zone: Zone::Graveyard,
                    }],
                }),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: conditional,
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            !matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }),
            "single eligible card must auto-resolve without EffectZoneChoice"
        );
        assert_eq!(state.objects[&hero].zone, Zone::Battlefield);
        assert_eq!(
            state
                .objects
                .get(&hero)
                .unwrap()
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            1,
            "Hero must enter with the conditional +1/+1 counter on the single-eligible path"
        );
    }

    /// CR 708.2a / CR 708.3: the singular `ChangeZone` path also consumes
    /// `face_down_profile` — the direct single-eligible branch turns the moved
    /// card face down on battlefield entry.
    #[test]
    fn change_zone_single_eligible_applies_face_down_profile() {
        use crate::types::ability::FaceDownProfile;
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Lone Creature".to_string(),
            Zone::Graveyard,
        );
        state.objects.get_mut(&card).unwrap().card_types.core_types = vec![CoreType::Creature];

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: Some(FaceDownProfile::vanilla_2_2()),
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = &state.objects[&card];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert!(
            obj.face_down,
            "singular ChangeZone must turn the card face down"
        );
        assert_eq!(obj.power(Reader::Outside), Some(2));
        assert_eq!(obj.toughness(Reader::Outside), Some(2));
        assert_eq!(obj.card_types.core_types, vec![CoreType::Creature]);
    }

    #[test]
    fn change_zone_single_eligible_preserves_face_down_exile_intent() {
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Hidden Exile Card".to_string(),
            Zone::Graveyard,
        );
        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Exile,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.context.face_down_in_exile = crate::types::ability::ExileConcealment::FaceDown;
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.objects[&card].face_down);
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, to: Zone::Exile, record, .. }
                if *object_id == card
                    && record
                        .trigger_source_context()
                        .is_some_and(|context| context.face_down)
        )));
    }

    #[test]
    fn effect_zone_choice_resume_preserves_face_down_exile_intent() {
        let mut state = GameState::new_two_player(42);
        let first = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Choice Exile A".to_string(),
            Zone::Graveyard,
        );
        let second = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Choice Exile B".to_string(),
            Zone::Graveyard,
        );
        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Exile,
                target: TargetFilter::Typed(TypedFilter::card().properties(vec![
                    FilterProp::InZone {
                        zone: Zone::Graveyard,
                    },
                ])),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(101),
            PlayerId(0),
        );
        ability.multi_target = Some(MultiTargetSpec::unlimited(0));
        ability.target_choice_timing = TargetChoiceTiming::Resolution;
        ability.context.face_down_in_exile = crate::types::ability::ExileConcealment::FaceDown;
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::EffectZoneChoice {
                face_down_in_exile: crate::types::ability::ExileConcealment::FaceDown,
                ..
            }
        ));
        let resumed = apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![first, second],
            },
        )
        .unwrap();
        events.extend(resumed.events);

        assert!(state.objects[&first].face_down);
        assert!(state.objects[&second].face_down);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event,
                    GameEvent::ZoneChanged { object_id, to: Zone::Exile, record, .. }
                        if (*object_id == first || *object_id == second)
                            && record
                                .trigger_source_context()
                                .is_some_and(|context| context.face_down)
                ))
                .count(),
            2
        );
    }

    /// CR 614.12b + CR 614.1c + CR 614.13: when a multi-target ChangeZone
    /// resolution moves two or more objects to the battlefield simultaneously
    /// and each has a per-permanent replacement choice (shock-land "pay 2
    /// life?" prompt), every chosen object must end up in the destination
    /// zone. Pre-fix, the first NeedsChoice abandoned the remaining iterations
    /// — only the first card ever entered the battlefield (issue #535).
    #[test]
    fn multi_target_change_zone_with_per_target_replacement_choice_processes_all_targets() {
        use crate::game::engine::apply_as_current;
        use crate::game::game_object::GameObject;
        use crate::types::ability::{
            AbilityCost, AbilityDefinition, AbilityKind, ReplacementDefinition, ReplacementMode,
        };
        use crate::types::actions::GameAction;
        use crate::types::replacements::ReplacementEvent;

        fn add_shock_in_library(state: &mut GameState, id: u64, owner: PlayerId) -> ObjectId {
            let obj_id = ObjectId(id);
            let mut obj = GameObject::new(
                obj_id,
                CardId(id),
                owner,
                format!("Shock {id}"),
                Zone::Library,
            );
            let repl = ReplacementDefinition::new(ReplacementEvent::Moved)
                .mode(ReplacementMode::MayCost {
                    cost: AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 2 },
                    },
                    decline: Some(Box::new(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::SetTapState {
                            target: TargetFilter::SelfRef,
                            scope: EffectScope::Single,
                            state: TapStateChange::Tap,
                        },
                    ))),
                })
                .valid_card(TargetFilter::SelfRef);
            obj.replacement_definitions = vec![repl].into();
            state.objects.insert(obj_id, obj);
            state
                .players
                .iter_mut()
                .find(|p| p.id == owner)
                .unwrap()
                .library
                .push_back(obj_id);
            obj_id
        }

        let mut state = GameState::new_two_player(42);
        let shock_a = add_shock_in_library(&mut state, 501, PlayerId(0));
        let shock_b = add_shock_in_library(&mut state, 502, PlayerId(0));

        // Active/priority player drives the choices.
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        let life_before = state.players[0].life;

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(shock_a), TargetRef::Object(shock_b)],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 101.4c: both targets were consulted and P0 holds both decisions;
        // P0 makes shock_a's first (announcement order), so the engine is
        // parked on shock_a's choice as before.
        answer_decision_order(&mut state, PlayerId(0), &[shock_a, shock_b], shock_a);
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "expected first ReplacementChoice, got {:?}",
            state.waiting_for
        );

        // Decline (index 1) — first shock enters tapped, no life paid.
        let _ = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("decline first replacement");

        // Discriminator: pre-fix this was Priority because the inner loop returned
        // after the first NeedsChoice and the second target was abandoned.
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "expected a SECOND ReplacementChoice for shock_b, got {:?} — second target was abandoned",
            state.waiting_for
        );

        // Decline the second one as well.
        let _ = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("decline second replacement");

        assert_eq!(
            state.objects[&shock_a].zone,
            Zone::Battlefield,
            "shock_a must end up on the battlefield"
        );
        assert_eq!(
            state.objects[&shock_b].zone,
            Zone::Battlefield,
            "shock_b must end up on the battlefield (pre-fix this was Library)"
        );
        assert!(
            state.objects[&shock_a].tapped,
            "shock_a declined → enters tapped"
        );
        assert!(
            state.objects[&shock_b].tapped,
            "shock_b declined → enters tapped"
        );
        assert_eq!(
            state.players[0].life, life_before,
            "both declined → no life paid"
        );
        assert!(
            state.active_change_zone_frame().is_none(),
            "resume slot must be cleared once the loop completes"
        );
    }

    #[test]
    fn multi_target_entry_counter_pause_keeps_change_zone_below_counter_child() {
        use crate::types::ability::{QuantityModification, ReplacementDefinition};
        use crate::types::replacements::ReplacementEvent;
        use crate::types::resolution::{ResolutionFrame, ResolutionStateWire};

        fn install_counter_replacement(
            state: &mut GameState,
            card_id: u64,
            name: &str,
            modification: QuantityModification,
        ) {
            let source_id = create_object(
                state,
                CardId(card_id),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&source_id)
                .expect("counter replacement source exists")
                .replacement_definitions
                .push(
                    ReplacementDefinition::new(ReplacementEvent::AddCounter)
                        .quantity_modification(modification),
                );
        }

        let mut state = GameState::new_two_player(42);
        install_counter_replacement(
            &mut state,
            910,
            "Counter Doubler",
            QuantityModification::DOUBLE,
        );
        install_counter_replacement(
            &mut state,
            911,
            "Counter Incrementer",
            QuantityModification::Plus { value: 1 },
        );
        let first = create_object(
            &mut state,
            CardId(912),
            PlayerId(0),
            "First entrant".to_string(),
            Zone::Graveyard,
        );
        let second = create_object(
            &mut state,
            CardId(913),
            PlayerId(0),
            "Second entrant".to_string(),
            Zone::Graveyard,
        );
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![(
                    CounterType::Plus1Plus1,
                    QuantityExpr::Fixed { value: 1 },
                )],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(first), TargetRef::Object(second)],
            ObjectId(914),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("multi-target entry resolves");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert_eq!(
            state
                .resolution_stack
                .iter()
                .map(ResolutionFrame::kind)
                .collect::<Vec<_>>(),
            vec![
                crate::types::resolution::FrameKind::ChangeZone,
                crate::types::resolution::FrameKind::BatchDelivery,
                crate::types::resolution::FrameKind::CounterAdditions,
            ],
            "the complete ChangeZone owner must remain below its ETB-counter child"
        );

        let saved = serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect("nested ChangeZone/counter prompt serializes as v2");
        let restored: ResolutionStateWire =
            serde_json::from_value(saved).expect("v2 nested prompt restores");
        let mut state = restored.into_game_state();

        for _ in 0..8 {
            if !matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
                break;
            }
            apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
                .expect("production replacement action resumes the counter child first");
        }

        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(state.active_change_zone_frame().is_none());
        assert!(state.active_counter_additions().is_none());
        for object_id in [first, second] {
            assert_eq!(state.objects[&object_id].zone, Zone::Battlefield);
            assert!(
                state.objects[&object_id]
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or_default()
                    > 0,
                "each entrant must finish its counter-replacement queue"
            );
        }
    }

    /// CR 708.2a + CR 708.3 (issue #2923 review): a face-down `ChangeZone` entry
    /// that PAUSES on a per-permanent replacement-ordering choice must resume FACE
    /// DOWN with the same profile — not face up. The face-down profile must ride
    /// the `PendingChangeZoneIteration` resume carrier (mirroring `enter_tapped`/
    /// `enter_transformed`/`enters_under_player`), so the drain's mover
    /// (`process_one_zone_move`) applies it on resume.
    ///
    /// Discriminator: pre-fix the carrier dropped `face_down_profile`, so the
    /// resumed object entered face up — exposing its real creature characteristics
    /// the Yedora-style effect was supposed to hide.
    ///
    /// CR 708.2a: the pause is forced by EXTERNAL replacements, not the entrant's
    /// own text. A face-down permanent has no own text, so its own self-replacement
    /// cannot fire face down (`object_replacement_candidate_applies` suppresses it);
    /// two opposite-direction enter-tap-state `Moved` effects on OTHER permanents
    /// (`is_entering == false`, guard inert) collide (CR 616.1e/f, last-applied-wins)
    /// and park each entering target — the same rules-valid mechanism as the morph
    /// sibling `paused_face_down_morph_entry_resumes_face_down`. Both targets pause,
    /// so BOTH resume through the stash/drain path and BOTH must end up face-down
    /// Forest lands. (The resume action is now replacement-ordering rather than a
    /// MayCost decline; both stay `ChooseReplacement`.)
    #[test]
    fn paused_face_down_change_zone_resumes_face_down_with_profile() {
        use crate::game::engine::apply_as_current;
        use crate::types::ability::{FaceDownBody, FaceDownProfile};

        let mut state = GameState::new_two_player(42);
        // Two creatures in library: the ChangeZone targets. Their own shock
        // self-replacement is inert on a face-down entry (CR 708.2a — no own text),
        // so clear it; the pause is driven purely by the EXTERNAL collision below.
        let shock_a = add_shock_in_library_for_test(&mut state, 701, PlayerId(0));
        let shock_b = add_shock_in_library_for_test(&mut state, 702, PlayerId(0));
        for id in [shock_a, shock_b] {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types = vec![CoreType::Creature];
            obj.base_card_types = obj.card_types.clone();
            obj.replacement_definitions = Default::default();
        }

        // EXTERNAL replacement-ordering collision (mirrors the morph sibling): two
        // opposite-direction enter-tap-state `Moved` effects on OTHER permanents.
        // `valid_card == None` (type-agnostic) matches every battlefield entrant;
        // `is_entering == false` (source ≠ entrant) so the CR 708.2a face-down
        // guard is inert and they still apply, colliding (CR 616.1e/f,
        // last-applied-wins) to park each entering target on a ReplacementChoice.
        {
            use crate::game::game_object::GameObject;
            use crate::types::ability::{AbilityDefinition, AbilityKind, ReplacementDefinition};
            use crate::types::replacements::ReplacementEvent;
            for (offset, name, tap) in [
                (0u64, "Frozen Aether", TapStateChange::Tap),
                (1, "Spelunking", TapStateChange::Untap),
            ] {
                let oid = ObjectId(9100 + offset);
                let mut src = GameObject::new(
                    oid,
                    CardId(9100 + offset),
                    PlayerId(1),
                    name.to_string(),
                    Zone::Battlefield,
                );
                src.replacement_definitions =
                    vec![ReplacementDefinition::new(ReplacementEvent::Moved)
                        .execute(AbilityDefinition::new(
                            AbilityKind::Spell,
                            Effect::SetTapState {
                                target: TargetFilter::SelfRef,
                                scope: EffectScope::Single,
                                state: tap,
                            },
                        ))
                        .destination_zone(Zone::Battlefield)
                        .description(name.to_string())]
                    .into();
                state.objects.insert(oid, src);
                state.battlefield.push_back(oid);
            }
        }

        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);

        // Yedora's profile: a Forest land — non-creature body, Land core type,
        // Forest subtype, no power/toughness.
        let forest_land = FaceDownProfile {
            power: None,
            toughness: None,
            body: FaceDownBody::Noncreature,
            extra_core_types: vec![CoreType::Land],
            subtypes: vec!["Forest".to_string()],
            ward: None,
            cause: crate::types::ability::FaceDownCause::Manifest,
        };

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: Some(forest_land.clone()),
                enters_modified_if: None,
            },
            vec![TargetRef::Object(shock_a), TargetRef::Object(shock_b)],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 101.4c: the sweep consulted both targets and P0 holds both
        // decisions; P0 makes shock_a's first (announcement order).
        answer_decision_order(&mut state, PlayerId(0), &[shock_a, shock_b], shock_a);
        // First target pauses on its replacement choice; the stash must carry the
        // face-down profile.
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "expected first ReplacementChoice, got {:?}",
            state.waiting_for
        );
        // R4c: the staged batch's asking member request is the delivery
        // authority and carries the same face-down profile the legacy carrier
        // held; the behavior assertions below are unchanged.
        let pending = staged_current_member_request(&state)
            .expect("a paused targeted ChangeZone must stash the iteration");
        assert_eq!(
            pending.face_down_profile.as_ref(),
            Some(&forest_land),
            "the paused carrier must preserve the face-down profile (pre-fix: None)"
        );

        // Decline both replacement choices, driving the loop through the
        // stash/drain resume path for both targets.
        let _ = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("decline first replacement");
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "expected a SECOND ReplacementChoice for shock_b, got {:?}",
            state.waiting_for
        );
        let _ = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("decline second replacement");

        // Both objects must have RESUMED face down as Forest lands (pre-fix they
        // resumed face up with their creature characteristics).
        for id in [shock_a, shock_b] {
            let obj = &state.objects[&id];
            assert_eq!(
                obj.zone,
                Zone::Battlefield,
                "object {id:?} must reach the battlefield"
            );
            assert!(
                obj.face_down,
                "object {id:?} must RESUME face down (pre-fix: face up)"
            );
            assert!(
                obj.card_types.core_types.contains(&CoreType::Land),
                "object {id:?} must be a Land, got {:?}",
                obj.card_types
            );
            assert!(
                !obj.card_types.core_types.contains(&CoreType::Creature),
                "object {id:?} must NOT be a creature, got {:?}",
                obj.card_types
            );
            assert!(
                obj.card_types.subtypes.iter().any(|s| s == "Forest"),
                "object {id:?} must have the Forest subtype, got {:?}",
                obj.card_types
            );
            assert!(
                obj.power(Reader::Outside).is_none() && obj.toughness(Reader::Outside).is_none(),
                "a face-down Forest land has no power/toughness, got {:?}/{:?}",
                obj.power(Reader::Outside),
                obj.toughness(Reader::Outside)
            );
        }

        assert!(
            state.active_change_zone_frame().is_none(),
            "resume slot must be cleared once the loop completes"
        );
    }

    /// Issue #567: `ChangeZoneAll::resolve_all` must stash remaining matches on
    /// `NeedsChoice` and resume via `drain_pending_change_zone_iteration` — the
    /// same contract as the targeted `ChangeZone` loop (issue #535).
    #[test]
    fn issue_567_change_zone_all_with_replacement_choice_processes_all_matches() {
        use crate::game::engine::apply_as_current;
        use crate::types::actions::GameAction;
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        let shock_a = add_shock_in_library_for_test(&mut state, 601, PlayerId(0));
        let shock_b = add_shock_in_library_for_test(&mut state, 602, PlayerId(0));
        for id in [shock_a, shock_b] {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.base_card_types = obj.card_types.clone();
        }

        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        let life_before = state.players[0].life;

        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();

        // CR 101.4c: the sweep consulted both matches, so P0 holds both
        // decisions and chooses the order.
        assert!(
            staged_change_zone(&state).is_some(),
            "resolve_all must stash remaining library matches on NeedsChoice"
        );
        answer_decision_order(&mut state, PlayerId(0), &[shock_a, shock_b], shock_b);
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "expected first ReplacementChoice, got {:?}",
            state.waiting_for
        );

        let _ = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("decline first replacement");

        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "expected a SECOND ReplacementChoice for shock_b, got {:?} — remaining matches were abandoned",
            state.waiting_for
        );

        let _ = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("decline second replacement");

        assert_eq!(state.objects[&shock_a].zone, Zone::Battlefield);
        assert_eq!(state.objects[&shock_b].zone, Zone::Battlefield);
        assert!(state.objects[&shock_a].tapped);
        assert!(state.objects[&shock_b].tapped);
        assert_eq!(state.players[0].life, life_before);
        assert!(state.active_change_zone_frame().is_none());
    }

    // ---------------------------------------------------------------------
    // Instruction performer (issue #10414): the effect's parsed `actor` alone
    // decides who performs a zone move. Nothing here is card-specific.
    // ---------------------------------------------------------------------

    // Latent typed contract, not a printed card: combine Mudhole's subject-form
    // mass exile with Palace Jailer's monarch duration. The optional redirect
    // below is synthetic too; declining it exposes the real delivery resume.
    fn assert_subject_mass_monarch_duration(paused: bool) {
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let cards: Vec<_> = (0..2)
            .map(|i| {
                create_object(
                    &mut state,
                    CardId(9800 + i),
                    PlayerId(1),
                    format!("Typed duration subject {i}"),
                    Zone::Graveyard,
                )
            })
            .collect();
        if paused {
            let source = create_object(
                &mut state,
                CardId(9802),
                PlayerId(0),
                "Synthetic optional exile redirect".to_string(),
                Zone::Battlefield,
            );
            let mut redirect = performer_test_pick_exile(
                None,
                TargetFilter::SelfRef,
                PlayerId(0),
                LibraryInstructionActor::Controller,
            )
            .effect;
            if let Effect::ChangeZone { destination, .. } = &mut redirect {
                *destination = Zone::Graveyard;
            }
            state
                .objects
                .get_mut(&source)
                .unwrap()
                .replacement_definitions
                .push(
                    ReplacementDefinition::new(ReplacementEvent::Moved)
                        .mode(ReplacementMode::Optional { decline: None })
                        .execute(AbilityDefinition::new(AbilityKind::Spell, redirect))
                        .destination_zone(Zone::Exile),
                );
        }
        let mut ability = performer_test_mass_exile(
            scoped_subject(),
            Some(Zone::Graveyard),
            card_leg(
                None,
                vec![FilterProp::Owned {
                    controller: ControllerRef::ScopedPlayer,
                }],
            ),
            PlayerId(0),
        );
        ability.scoped_player = Some(PlayerId(1));
        ability.duration = Some(Duration::UntilOpponentBecomesMonarch);
        resolve_all(&mut state, &ability, &mut Vec::new()).expect("typed mass exile resolves");
        if paused {
            // CR 101.4c + CR 616.1 (this PR's staged population): the
            // sweep consulted both P1-owned cards, so P1 holds both decisions and
            // first chooses which to make.
            answer_decision_order(&mut state, PlayerId(1), &cards, cards[0]);
            for _ in 0..2 {
                assert!(matches!(
                    state.waiting_for,
                    WaitingFor::ReplacementChoice { .. }
                ));
                crate::game::engine::apply_as_current(
                    &mut state,
                    GameAction::ChooseReplacement { index: 1 },
                )
                .expect("decline the synthetic redirect");
            }
            assert!(state.active_change_zone_frame().is_none());
        }
        for id in &cards {
            assert_eq!(state.objects[id].zone, Zone::Exile);
            assert_eq!(state.objects[id].exiled_by, Some(PlayerId(1)));
        }
        // CR 610.3: the duration's opponent relation remains relative to P0,
        // independently of P1 performing every exile, including resumed ones.
        let mut events = vec![GameEvent::MonarchChanged {
            player_id: PlayerId(0),
        }];
        crate::game::engine::check_exile_returns(&mut state, &mut events);
        for id in &cards {
            assert_eq!(
                state.objects[id].zone,
                Zone::Exile,
                "P0 is not their own opponent"
            );
        }
        let mut events = vec![GameEvent::MonarchChanged {
            player_id: PlayerId(1),
        }];
        crate::game::engine::check_exile_returns(&mut state, &mut events);
        for id in cards {
            assert_eq!(
                state.objects[&id].zone,
                Zone::Graveyard,
                "P1 is P0's opponent"
            );
        }
        assert!(state.exile_links.is_empty());
    }

    #[test]
    fn subject_mass_exile_duration_stays_controller_relative() {
        assert_subject_mass_monarch_duration(false);
    }

    #[test]
    fn paused_subject_mass_exile_duration_stays_controller_relative() {
        assert_subject_mass_monarch_duration(true);
    }

    /// The actor the parser binds for a scoped or targeted player subject
    /// ("that player exiles …", "target player exiles …").
    fn scoped_subject() -> LibraryInstructionActor {
        LibraryInstructionActor::Player {
            player: TargetFilter::ScopedPlayer,
        }
    }

    fn performer_test_mass_exile(
        actor: LibraryInstructionActor,
        origin: Option<Zone>,
        target: TargetFilter,
        controller: PlayerId,
    ) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor,
                origin,
                destination: Zone::Exile,
                target,
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(9700),
            controller,
        )
    }

    fn performer_test_pick_exile(
        origin: Option<Zone>,
        target: TargetFilter,
        controller: PlayerId,
        actor: LibraryInstructionActor,
    ) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::ChangeZone {
                actor,
                origin,
                destination: Zone::Exile,
                target,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
                library_shuffle: Default::default(),
            },
            vec![],
            ObjectId(9700),
            controller,
        )
    }

    fn card_leg(controller: Option<ControllerRef>, properties: Vec<FilterProp>) -> TargetFilter {
        TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Card],
            controller,
            properties,
        })
    }

    fn owned_by_scoped_player() -> FilterProp {
        FilterProp::Owned {
            controller: ControllerRef::ScopedPlayer,
        }
    }

    /// Equivalent encodings of "the scoped player's library card" that earlier
    /// reviews of this issue paired: a typed `controller` and its `Owned`
    /// rewrite, an inline zone and an explicit origin, a split conjunction, a
    /// negated graveyard leg, a double negation and a one-leg disjunction.
    fn scoped_library_card_encodings() -> Vec<(&'static str, Option<Zone>, TargetFilter)> {
        let library = FilterProp::InZone {
            zone: Zone::Library,
        };
        let library_or_graveyard = FilterProp::InAnyZone {
            zones: vec![Zone::Library, Zone::Graveyard],
        };
        let owned_library = card_leg(None, vec![owned_by_scoped_player(), library.clone()]);
        let owned_library_or_graveyard =
            card_leg(None, vec![owned_by_scoped_player(), library_or_graveyard]);
        vec![
            (
                "typed controller, inline zone",
                None,
                card_leg(Some(ControllerRef::ScopedPlayer), vec![library.clone()]),
            ),
            ("owned, inline zone", None, owned_library.clone()),
            (
                "owned, explicit origin",
                Some(Zone::Library),
                card_leg(None, vec![owned_by_scoped_player()]),
            ),
            (
                "split conjunction",
                Some(Zone::Library),
                TargetFilter::And {
                    filters: vec![
                        owned_library_or_graveyard.clone(),
                        card_leg(None, vec![library]),
                    ],
                },
            ),
            (
                "negated graveyard leg",
                Some(Zone::Library),
                TargetFilter::And {
                    filters: vec![
                        owned_library_or_graveyard,
                        TargetFilter::Not {
                            filter: Box::new(card_leg(
                                None,
                                vec![FilterProp::InZone {
                                    zone: Zone::Graveyard,
                                }],
                            )),
                        },
                    ],
                },
            ),
            (
                "double negation",
                Some(Zone::Library),
                TargetFilter::Not {
                    filter: Box::new(TargetFilter::Not {
                        filter: Box::new(owned_library.clone()),
                    }),
                },
            ),
            (
                "one-leg disjunction",
                Some(Zone::Library),
                TargetFilter::Or {
                    filters: vec![owned_library],
                },
            ),
        ]
    }

    /// Exiles with one encoding through `resolve_all` (mass) or `resolve` (a
    /// single-eligible pick) for controller P0 and scoped player P1, and
    /// returns each exiled card's name and `exiled_by`. The board holds one
    /// matching card and two near misses: P1's graveyard card and P0's
    /// library card.
    fn scoped_library_exile_outcome(
        mass: bool,
        actor: LibraryInstructionActor,
        origin: Option<Zone>,
        target: TargetFilter,
    ) -> Vec<(String, Option<PlayerId>)> {
        let mut state = GameState::new_two_player(42);
        for (card, owner, name, zone) in [
            (9710, 1, "P1 library card", Zone::Library),
            (9711, 1, "P1 graveyard card", Zone::Graveyard),
            (9712, 0, "P0 library card", Zone::Library),
        ] {
            create_object(
                &mut state,
                CardId(card),
                PlayerId(owner),
                name.to_string(),
                zone,
            );
        }
        let mut ability = if mass {
            performer_test_mass_exile(actor, origin, target, PlayerId(0))
        } else {
            performer_test_pick_exile(origin, target, PlayerId(0), actor)
        };
        ability.scoped_player = Some(PlayerId(1));
        let mut events = Vec::new();
        if mass {
            resolve_all(&mut state, &ability, &mut events).expect("mass exile resolves");
        } else {
            resolve(&mut state, &ability, &mut events).expect("pick resolves");
        }
        assert!(
            !matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }),
            "a single eligible card takes the prompt-free path"
        );
        let mut exiled: Vec<_> = state
            .objects
            .values()
            .filter(|object| object.zone == Zone::Exile)
            .map(|object| (object.name.clone(), object.exiled_by))
            .collect();
        exiled.sort();
        exiled
    }

    /// CR 608.2c: who performs a zone move is the instruction's parsed actor,
    /// so equivalent filter encodings select the same card and record the same
    /// exiling player through both the mass (`ChangeZoneAll`) and pick
    /// (`ChangeZone`) resolvers: the controller for a subjectless instruction
    /// ("exile a nonland card from their library", Rahilda, Wanted Cutthroat),
    /// the subject for a subject-form one ("that player exiles …").
    ///
    /// Revert sensitivity: crediting `ability.controller` regardless of the
    /// actor (the pre-fix performer) records P0 on every subject row.
    #[test]
    fn performer_follows_the_actor_across_resolvers_and_equivalent_encodings() {
        for (actor, performer) in [
            (LibraryInstructionActor::Controller, PlayerId(0)),
            (scoped_subject(), PlayerId(1)),
        ] {
            for (label, origin, filter) in scoped_library_card_encodings() {
                let mass =
                    scoped_library_exile_outcome(true, actor.clone(), origin, filter.clone());
                let pick = scoped_library_exile_outcome(false, actor.clone(), origin, filter);
                assert_eq!(
                    mass,
                    vec![("P1 library card".to_string(), Some(performer))],
                    "{label} ({actor:?}): the mass move exiles exactly the scoped library card"
                );
                assert_eq!(
                    pick, mass,
                    "{label} ({actor:?}): the pick matches the mass move"
                );
            }
        }
    }

    /// CR 608.2c: a random single pick with a subject ("that player exiles a
    /// card at random from their hand") is that subject's exile. This reaches
    /// the `TargetSelectionMode::Random` pick of `resolve`, and two eligible
    /// cards make the random draw observable (one is exiled, the other stays).
    /// Rona, Tolarian Obliterator ("that source's controller exiles a card from
    /// their hand at random") reaches the same pick with a parent-target subject.
    ///
    /// Revert sensitivity: recording `ability.controller` as the performer
    /// yields `Some(P0)` and fails the `exiled_by == Some(P1)` assertion.
    #[test]
    fn random_single_pick_with_a_subject_records_that_player() {
        let mut state = GameState::new_two_player(42);
        let mk = |state: &mut GameState, card: u64, owner: u8, name: &str| {
            create_object(
                state,
                CardId(card),
                PlayerId(owner),
                name.to_string(),
                Zone::Hand,
            )
        };
        let p1_a = mk(&mut state, 9740, 1, "P1 Hand A");
        let p1_b = mk(&mut state, 9741, 1, "P1 Hand B");
        let p0_card = mk(&mut state, 9742, 0, "P0 Hand Card");

        let filter = card_leg(
            None,
            vec![
                FilterProp::Owned {
                    controller: ControllerRef::ScopedPlayer,
                },
                FilterProp::InZone { zone: Zone::Hand },
            ],
        );
        let mut ability =
            performer_test_pick_exile(Some(Zone::Hand), filter, PlayerId(0), scoped_subject());
        ability.target_selection_mode = TargetSelectionMode::Random;
        ability.scoped_player = Some(PlayerId(1));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("random hand pick resolves");

        // Reach-guards: exactly one of the two P1 cards was drawn at random,
        // nothing prompted, and the controller's own card was untouched.
        let exiled: Vec<ObjectId> = [p1_a, p1_b]
            .into_iter()
            .filter(|id| state.objects[id].zone == Zone::Exile)
            .collect();
        assert_eq!(exiled.len(), 1, "exactly one of the two P1 cards is exiled");
        let kept = if exiled[0] == p1_a { p1_b } else { p1_a };
        assert_eq!(state.objects[&kept].zone, Zone::Hand);
        assert_eq!(state.objects[&p0_card].zone, Zone::Hand);
        assert!(!matches!(
            state.waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ));

        assert_eq!(
            state.objects[&exiled[0]].exiled_by,
            Some(PlayerId(1)),
            "the subject of a random pick is the exiling player"
        );
    }

    /// CR 608.2c + CR 609.3: only an at-random pick that finds no card records the
    /// missing referent. A chosen pick from the same empty hand leaves it unset, and so
    /// does a random pick that exiles a card.
    #[test]
    fn only_an_empty_random_pick_records_a_missing_referent() {
        for (mode, cards, missing) in [
            (
                TargetSelectionMode::Random,
                0,
                Some(ParentTargetMissingReason::ChooseFromZone),
            ),
            (TargetSelectionMode::Chosen, 0, None),
            (TargetSelectionMode::Random, 1, None),
        ] {
            let mut state = GameState::new_two_player(42);
            for card in 0..cards {
                create_object(
                    &mut state,
                    CardId(9750 + card),
                    PlayerId(0),
                    "Hand Card".to_string(),
                    Zone::Hand,
                );
            }
            let filter = card_leg(
                Some(ControllerRef::You),
                vec![FilterProp::InZone { zone: Zone::Hand }],
            );
            let mut ability = performer_test_pick_exile(
                Some(Zone::Hand),
                filter,
                PlayerId(0),
                LibraryInstructionActor::default(),
            );
            ability.target_selection_mode = mode;
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).expect("the pick resolves");

            let ctx = format!("{mode:?} from {cards} card(s)");
            assert_eq!(state.exile.len() as u64, cards, "{ctx}");
            assert_eq!(state.last_effect_count, Some(cards as i32), "{ctx}");
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::ChangeZone,
                        ..
                    }
                )),
                "{ctx}"
            );
            assert_eq!(state.last_parent_target_missing_reason, missing, "{ctx}");
        }
    }

    /// CR 701.23b + CR 609.3 + CR 608.2c: after a search that found nothing, an inherited
    /// object's put step (`Any` from no zone or the library, `TrackedSet`) moves nothing and
    /// hands the miss on only to a targetless, not-illegal sub of a put without
    /// `forward_result`; every other filter, origin, reason or binding moves its object.
    #[test]
    fn empty_search_put_moves_nothing_and_hands_the_miss_to_its_own_continuation() {
        use crate::types::ability::TargetReadOrigin;
        use ParentTargetMissingReason as R;
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Sub {
            None,
            Targetless,
            Own,
            Illegal,
        }
        for (filter, slot) in [
            (TargetFilter::Any, false),
            (
                TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                false,
            ),
            (TargetFilter::Typed(TypedFilter::default()), true),
        ] {
            let effect = performer_test_pick_exile(
                None,
                filter,
                PlayerId(0),
                LibraryInstructionActor::Controller,
            )
            .effect;
            assert_eq!(
                crate::types::ability::extract_target_filter_from_effect(&effect).is_some(),
                slot
            );
        }
        let tracked = TargetFilter::TrackedSet {
            id: TrackedSetId(0),
        };
        let s = Some(R::SearchLibrary);
        // (filter, origin, reason, inherited object bound, the object moves)
        let cases = [
            (TargetFilter::Any, None, s, true, false),
            (TargetFilter::Any, Some(Zone::Library), s, true, false),
            (tracked.clone(), None, s, true, false),
            (TargetFilter::ParentTarget, None, s, true, false),
            (TargetFilter::Any, Some(Zone::Hand), s, true, true),
            (TargetFilter::Any, Some(Zone::Battlefield), s, true, true),
            (TargetFilter::Any, None, None, true, true),
            (TargetFilter::Any, Some(Zone::Library), None, true, true),
            (TargetFilter::Any, None, Some(R::Dig), true, true),
            (TargetFilter::Any, None, Some(R::ChooseFromZone), true, true),
            (TargetFilter::Any, None, Some(R::ExileTop), true, true),
            (TargetFilter::Any, None, Some(R::RevealUntil), true, true),
            (
                TargetFilter::Any,
                None,
                Some(R::RevealHandChoice),
                true,
                true,
            ),
            (tracked.clone(), None, Some(R::Dig), true, true),
            (tracked.clone(), None, None, true, true),
            (tracked.clone(), None, s, false, true),
            (TargetFilter::ParentTarget, None, None, true, true),
        ];
        for (filter, origin, reason, bound, moves) in cases {
            for (sub, forward) in [
                (Sub::None, false),
                (Sub::Targetless, false),
                (Sub::Targetless, true),
                (Sub::Own, false),
                (Sub::Illegal, false),
            ] {
                let mut state = GameState::new_two_player(42);
                let card = create_object(
                    &mut state,
                    CardId(9750),
                    PlayerId(0),
                    "Bound".to_string(),
                    origin.unwrap_or(Zone::Graveyard),
                );
                let set = TrackedSetId(state.next_tracked_set_id);
                state.next_tracked_set_id += 1;
                state
                    .tracked_object_sets
                    .insert(set, if bound { vec![] } else { vec![card] });
                state.chain_tracked_set_id = Some(set);
                let mut ability = performer_test_pick_exile(
                    origin,
                    filter.clone(),
                    PlayerId(0),
                    LibraryInstructionActor::Controller,
                );
                ability.targets = if bound {
                    vec![TargetRef::Object(card)]
                } else {
                    vec![]
                };
                ability.parent_target_missing_reason = reason;
                ability.forward_result = forward;
                if sub != Sub::None {
                    let targets = if sub == Sub::Own {
                        vec![TargetRef::Player(PlayerId(1))]
                    } else {
                        vec![]
                    };
                    let mut child =
                        ResolvedAbility::new(Effect::NoOp, targets, ObjectId(9701), PlayerId(0));
                    if sub == Sub::Illegal {
                        child.parent_target_missing_reason = Some(R::IllegalAnnouncement {
                            origin: TargetReadOrigin::OwnAnnouncement,
                        });
                        assert!(child.has_authoritative_empty_binding());
                    }
                    ability.sub_ability = Some(Box::new(child));
                }
                resolve(&mut state, &ability, &mut Vec::new()).unwrap();
                let ctx =
                    format!("{filter:?} {origin:?} {reason:?} bound={bound} {sub:?} fwd={forward}");
                assert_eq!(state.objects[&card].zone == Zone::Exile, moves, "{ctx}");
                let handed_on = sub == Sub::Targetless
                    && !forward
                    && !moves
                    && filter != TargetFilter::ParentTarget;
                assert_eq!(
                    state.last_parent_target_missing_reason,
                    handed_on.then_some(R::SearchLibrary),
                    "{ctx}"
                );
                if !moves {
                    assert_eq!(state.last_effect_count, Some(0), "{ctx}");
                }
            }
        }
    }

    /// CR 608.2c + CR 108.3: an `actor` naming the parent target's owner ("its
    /// owner shuffles it into their library": Blink, Deglamer, Inferno
    /// Hellion) credits that owner, not the controller of the moved object or
    /// of the ability. Those cards move to a library, where nothing observes
    /// the performer, so this synthetic row exiles to make the credit
    /// observable; the printed owner-performed exile is Ashiok, Nightmare
    /// Muse's -3, exercised through the public path in
    /// `exile_attribution_10414.rs`.
    ///
    /// Revert sensitivity: crediting `ability.controller` records P0.
    #[test]
    fn parent_target_owner_actor_credits_the_owner() {
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(9750),
            PlayerId(1),
            "Borrowed permanent".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&card).unwrap().controller = PlayerId(0);
        let mut ability = performer_test_pick_exile(
            None,
            TargetFilter::ParentTarget,
            PlayerId(0),
            LibraryInstructionActor::Player {
                player: TargetFilter::ParentTargetOwner,
            },
        );
        ability.targets = vec![TargetRef::Object(card)];
        resolve(&mut state, &ability, &mut Vec::new()).expect("the exile resolves");
        assert_eq!(state.objects[&card].zone, Zone::Exile);
        assert_eq!(
            state.objects[&card].exiled_by,
            Some(PlayerId(1)),
            "the owner performs the move, not the controller of the moved permanent"
        );
    }

    /// CR 614.6 + CR 608.2c: in a draw replacement ("that player exiles the top
    /// card of one of their opponents' libraries face down instead", Shared
    /// Fate) three players are told apart: the drawer, whose replaced draw it
    /// is and who performs the exile; the owner of the library the card leaves;
    /// and the controller of the replacement. The parser stamps the drawer as
    /// `Player { PostReplacementDamageTarget }` (`subject_actor_tests`); this
    /// row resolves that actor against a replaced draw. Synthetic: the
    /// printed Shared Fate parses its target as the drawer too, so no printed
    /// card reaches this shape end to end; the move is the resolver's own
    /// exile of an announced card.
    ///
    /// Revert sensitivity: crediting `ability.controller` records P0; crediting
    /// the library owner records P2.
    #[test]
    fn draw_replacement_drawer_performs_apart_from_library_owner_and_controller() {
        let (controller, drawer, library_owner) = (PlayerId(0), PlayerId(1), PlayerId(2));
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        let card = create_object(
            &mut state,
            CardId(9751),
            library_owner,
            "Opponent library card".to_string(),
            Zone::Library,
        );
        let placeholder = ResolvedAbility::new(Effect::NoOp, vec![], ObjectId(9701), controller);
        let mut drain = crate::types::game_state::PostReplacementDrain::ready(
            crate::types::ability::PostReplacementContinuation::Resolved(Box::new(placeholder)),
        );
        drain.event_target = Some(TargetRef::Player(drawer));
        let mut drains = crate::types::game_state::PostReplacementDrainStack::default();
        assert!(drains.install(
            drain,
            crate::types::game_state::ResidentDrainPolicy::KeepResident,
        ));
        state.resolution_stack.push_post_replacement(drains);

        let mut ability = performer_test_pick_exile(
            None,
            TargetFilter::ParentTarget,
            controller,
            LibraryInstructionActor::Player {
                player: TargetFilter::PostReplacementDamageTarget,
            },
        );
        ability.targets = vec![TargetRef::Object(card)];
        resolve(&mut state, &ability, &mut Vec::new()).expect("the exile resolves");

        assert_eq!(state.objects[&card].zone, Zone::Exile);
        assert_eq!(state.objects[&card].owner, library_owner);
        assert_eq!(
            state.objects[&card].exiled_by,
            Some(drawer),
            "the drawing player performs the exile, not the controller or the library's owner"
        );
    }

    /// CR 614.12 + CR 701.24a + CR 701.24d: a parser-emitted mass “shuffle
    /// [set] into [library]” move that parks on per-member replacement choices
    /// retains its terminal-shuffle placement through every resume. The member
    /// moves must not auto-shuffle, leaving exactly the one terminal Shuffle.
    fn paused_terminal_mass_library_shuffle_events(cant_shuffle: bool) -> Vec<GameEvent> {
        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        let first = create_object(
            &mut state,
            CardId(9501),
            PlayerId(0),
            "First graveyard card".to_string(),
            Zone::Graveyard,
        );
        let second = create_object(
            &mut state,
            CardId(9502),
            PlayerId(0),
            "Second graveyard card".to_string(),
            Zone::Graveyard,
        );
        let replacement_source = create_object(
            &mut state,
            CardId(9503),
            PlayerId(0),
            "Optional library redirect".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&replacement_source)
            .expect("replacement source exists")
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .mode(ReplacementMode::Optional { decline: None })
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::ChangeZone {
                            actor: crate::types::ability::LibraryInstructionActor::Controller,
                            library_shuffle: Default::default(),
                            origin: None,
                            destination: Zone::Exile,
                            target: TargetFilter::Any,
                            owner_library: false,
                            enter_transformed: false,
                            enters_under: None,
                            enter_tapped: EtbTapState::Unspecified,
                            enters_attacking: false,
                            up_to: false,
                            enter_with_counters: vec![],
                            conditional_enter_with_counters: vec![],
                            face_down_profile: None,
                            enters_modified_if: None,
                        },
                    ))
                    .destination_zone(Zone::Library),
            );
        if cant_shuffle {
            state
                .objects
                .get_mut(&replacement_source)
                .expect("replacement source exists")
                .static_definitions
                .push(
                    StaticDefinition::new(StaticMode::Other("CantShuffle".to_string())).affected(
                        TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You)),
                    ),
                );
        }

        let mass_move = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Graveyard),
                destination: Zone::Library,
                target: TargetFilter::Any,
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: LibraryShuffleMode::TerminalShuffle,
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(9500),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_all(&mut state, &mass_move, &mut events).expect("first member pauses");
        // CR 101.4c: the sweep consulted both members and P0 holds both
        // decisions; P0 makes the first member's first (announcement order).
        answer_decision_order(&mut state, PlayerId(0), &[first, second], first);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert_eq!(
            staged_current_member_request(&state)
                .and_then(|request| request.library_placement.clone()),
            Some(LibraryPosition::Bottom),
            "the first replacement pause must retain terminal-shuffle suppression"
        );

        let first_resume = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("decline first optional replacement");
        events.extend(first_resume.events);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert_eq!(
            staged_current_member_request(&state)
                .and_then(|request| request.library_placement.clone()),
            Some(LibraryPosition::Bottom),
            "the second replacement pause must retain terminal-shuffle suppression"
        );

        let second_resume =
            apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
                .expect("decline second optional replacement");
        events.extend(second_resume.events);
        assert_eq!(state.objects[&first].zone, Zone::Library);
        assert_eq!(state.objects[&second].zone, Zone::Library);
        assert!(
            !events.iter().any(|event| matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    action: crate::types::events::PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )),
            "the mass members must not auto-shuffle before the terminal instruction"
        );

        let terminal_shuffle = ResolvedAbility::new(
            Effect::Shuffle {
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(9500),
            PlayerId(0),
        );
        crate::game::effects::shuffle::resolve(&mut state, &terminal_shuffle, &mut events)
            .expect("terminal shuffle resolves");
        events
    }

    #[test]
    fn paused_mass_library_shuffle_has_one_terminal_shuffle() {
        let events = paused_terminal_mass_library_shuffle_events(false);
        let shuffled_players: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::PlayerPerformedAction {
                    player_id,
                    action: crate::types::events::PlayerActionKind::ShuffledLibrary,
                    ..
                } => Some(*player_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            shuffled_players,
            vec![PlayerId(0)],
            "two paused member moves followed by one terminal Shuffle must emit one shuffle"
        );
    }

    #[test]
    fn paused_mass_library_shuffle_respects_cant_shuffle() {
        let events = paused_terminal_mass_library_shuffle_events(true);
        assert!(
            !events.iter().any(|event| matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    action: crate::types::events::PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )),
            "CantShuffle suppresses the terminal Shuffle and the paused member moves"
        );
    }

    /// Supplemental authority fixture for Scientists' selected population.
    /// Malformed bindings below have no printed-card counterpart; production
    /// coverage uses the full Scientists and Unification integration cards.
    fn selected_owner_shuffle_for_test(source: ObjectId) -> ResolvedAbility {
        let definition = crate::parser::oracle_effect::parse_effect_chain(
            "Shuffle all permanents you own into your library.",
            AbilityKind::Spell,
        );
        let mut ability =
            crate::game::ability_utils::build_resolved_from_def(&definition, source, PlayerId(0));
        let Effect::ChangeZoneAll { origin, target, .. } = &mut ability.effect else {
            panic!("mass shuffle fixture must reach ChangeZoneAll");
        };
        *origin = None;
        *target = TargetFilter::ParentTarget;
        assert!(ability
            .sub_ability
            .as_deref()
            .is_some_and(super::super::is_owner_library_shuffle_consumer));
        ability
    }

    /// CR 701.24c + CR 608.2c: successive selected instructions replace the
    /// prospective owners, including an empty declaration after a nonempty one.
    #[test]
    fn selected_owner_shuffle_publication_is_fresh_even_when_empty() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(9600),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let first = create_object(
            &mut state,
            CardId(9601),
            PlayerId(0),
            "First".to_string(),
            Zone::Graveyard,
        );
        let second = create_object(
            &mut state,
            CardId(9602),
            PlayerId(1),
            "Second".to_string(),
            Zone::Exile,
        );
        let mut ability = selected_owner_shuffle_for_test(source);
        let mut previous = None;
        for (objects, owners) in [
            (vec![first], vec![PlayerId(0)]),
            (vec![second], vec![PlayerId(1)]),
            (vec![], vec![]),
        ] {
            ability.targets = objects.iter().copied().map(TargetRef::Object).collect();
            resolve_all(&mut state, &ability, &mut Vec::new()).unwrap();
            let id = state.chain_tracked_set_id.expect("fresh owner publication");
            assert_ne!(Some(id), previous);
            previous = Some(id);
            let published: Vec<_> = state.tracked_set_participants[&id]
                .iter()
                .map(|(player, _)| *player)
                .collect();
            assert_eq!(published, owners);
            for object in objects {
                assert_eq!(state.objects[&object].zone, Zone::Library);
            }
            assert_eq!(state.objects[&source].zone, Zone::Battlefield);
        }
    }

    /// CR 608.2c: contradictory parent bindings cannot choose an arbitrary
    /// player's population or publish owners before refusing the instruction.
    #[test]
    fn selected_owner_shuffle_refuses_mixed_parent_binding() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(9600),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let mut ability = selected_owner_shuffle_for_test(source);
        for targets in [
            vec![TargetRef::Object(source), TargetRef::Player(PlayerId(1))],
            vec![
                TargetRef::Player(PlayerId(0)),
                TargetRef::Player(PlayerId(1)),
            ],
        ] {
            ability.targets = targets;
            assert!(resolve_all(&mut state, &ability, &mut Vec::new()).is_err());
            assert_eq!(state.chain_tracked_set_id, None);
            assert_eq!(state.objects[&source].zone, Zone::Battlefield);
        }
    }

    /// CR 400.7 + CR 608.2b-c: a declaration stamped illegal at resolution never
    /// renumbers the later live object slot; a qualified player is not empty.
    /// Supplemental consumer test: models the stack's legality stamp, rather
    /// than testing announcement-pin validation through the public pipeline.
    #[test]
    fn selected_owner_shuffle_illegal_slots_preserve_declared_positions() {
        let mut state = GameState::new_two_player(42);
        let first = create_object(
            &mut state,
            CardId(9601),
            PlayerId(0),
            "First".to_string(),
            Zone::Graveyard,
        );
        let second = create_object(
            &mut state,
            CardId(9602),
            PlayerId(1),
            "Second".to_string(),
            Zone::Graveyard,
        );
        let source = ObjectId(9600);
        let mut ability = selected_owner_shuffle_for_test(source);
        ability.targets = vec![TargetRef::Object(first), TargetRef::Object(second)];
        ability.announce_target_pins(&state);
        let mut root = ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(first)],
            source,
            PlayerId(0),
        )
        .sub_ability(ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(second)],
            source,
            PlayerId(0),
        ));
        root.announce_target_pins(&state);
        zones::move_to_zone(&mut state, first, Zone::Exile, &mut Vec::new());
        zones::move_to_zone(&mut state, first, Zone::Graveyard, &mut Vec::new());
        // CR 608.2b: stack::record_illegal_target_slots writes this chain-indexed
        // stamp to the resolving carrier before executing its validated ability.
        root.illegal_target_slots = vec![0];
        state.resolving_stack_entry = Some(StackEntry {
            id: source,
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(root),
            },
        });
        assert_eq!(
            crate::game::targeting::resolve_live_parent_slot_from_root(&state, &ability, 0),
            None
        );
        assert_eq!(
            crate::game::targeting::resolve_live_parent_slot_from_root(&state, &ability, 1),
            Some(TargetRef::Object(second))
        );
        if let Effect::ChangeZoneAll { target, .. } = &mut ability.effect {
            *target = TargetFilter::ParentTargetSlot { index: 1 };
        }
        resolve_all(&mut state, &ability, &mut Vec::new()).unwrap();
        assert_eq!(state.objects[&first].zone, Zone::Graveyard);
        assert_eq!(state.objects[&second].zone, Zone::Library);

        let root = ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Player,
            },
            vec![TargetRef::Player(PlayerId(1))],
            source,
            PlayerId(0),
        );
        state.resolving_stack_entry.as_mut().unwrap().kind = StackEntryKind::ActivatedAbility {
            source_id: source,
            ability: Box::new(root),
        };
        if let Effect::ChangeZoneAll { target, .. } = &mut ability.effect {
            *target = TargetFilter::ParentTargetSlot { index: 0 };
        }
        let publication = state.chain_tracked_set_id;
        assert!(resolve_all(&mut state, &ability, &mut Vec::new()).is_err());
        assert_eq!(state.chain_tracked_set_id, publication);
        assert_eq!(state.objects[&first].zone, Zone::Graveyard);
    }

    /// CR 608.2c: an origin-less typed population retains mass semantics;
    /// the selected-object gate must not swallow it as an empty parent set.
    #[test]
    fn originless_typed_owner_shuffle_retains_mass_population() {
        let mut state = GameState::new_two_player(42);
        let object = create_object(
            &mut state,
            CardId(9600),
            PlayerId(0),
            "Population member".to_string(),
            Zone::Battlefield,
        );
        let mut ability = selected_owner_shuffle_for_test(ObjectId(9601));
        if let Effect::ChangeZoneAll { target, .. } = &mut ability.effect {
            *target = TargetFilter::Typed(TypedFilter::card());
        }
        resolve_all(&mut state, &ability, &mut Vec::new()).unwrap();
        assert_eq!(state.objects[&object].zone, Zone::Library);
        let id = state.chain_tracked_set_id.expect("mass publication");
        assert_eq!(
            state.tracked_set_participants[&id],
            vec![(PlayerId(0), ThisWayCause::OwnerLibraryShuffleSubject)]
        );
    }

    /// CR 614.12 + CR 701.24a: A parser-produced owner shuffle publishes its
    /// complete owner population before the first replacement pause and keeps
    /// that same ledger through every resumed member. The terminal shuffle then
    /// runs once for the designated owner after both moves complete.
    #[test]
    fn prospective_owner_shuffle_survives_repeated_replacement_pauses() {
        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        let first = create_object(
            &mut state,
            CardId(9_601),
            PlayerId(0),
            "First owned permanent".to_string(),
            Zone::Battlefield,
        );
        let second = create_object(
            &mut state,
            CardId(9_602),
            PlayerId(0),
            "Second owned permanent".to_string(),
            Zone::Battlefield,
        );
        for id in [first, second] {
            state
                .objects
                .get_mut(&id)
                .expect("owned permanent exists")
                .card_types
                .core_types
                .push(CoreType::Creature);
        }
        let replacement_source = create_object(
            &mut state,
            CardId(9_603),
            PlayerId(1),
            "Optional library redirect".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&replacement_source)
            .expect("replacement source exists")
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .mode(ReplacementMode::Optional { decline: None })
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::ChangeZone {
                            actor: crate::types::ability::LibraryInstructionActor::Controller,
                            library_shuffle: Default::default(),
                            origin: None,
                            destination: Zone::Exile,
                            target: TargetFilter::Any,
                            owner_library: false,
                            enter_transformed: false,
                            enters_under: None,
                            enter_tapped: EtbTapState::Unspecified,
                            enters_attacking: false,
                            up_to: false,
                            enter_with_counters: vec![],
                            conditional_enter_with_counters: vec![],
                            face_down_profile: None,
                            enters_modified_if: None,
                        },
                    ))
                    .destination_zone(Zone::Library),
            );

        let definition = crate::parser::oracle_effect::parse_effect_chain(
            "Shuffle all permanents you own into your library.",
            AbilityKind::Spell,
        );
        assert!(matches!(
            definition.effect.as_ref(),
            Effect::ChangeZoneAll {
                library_shuffle: LibraryShuffleMode::TerminalShuffle,
                ..
            }
        ));
        let ability = crate::game::ability_utils::build_resolved_from_def(
            &definition,
            ObjectId(9_600),
            PlayerId(0),
        );
        let mut events = Vec::new();
        super::super::resolve_ability_chain(&mut state, &ability, &mut events, 0)
            .expect("owner shuffle reaches its first replacement pause");
        // CR 101.4c: the sweep consulted both permanents and P0 holds both
        // decisions; P0 makes the first permanent's first (announcement order).
        answer_decision_order(&mut state, PlayerId(0), &[first, second], first);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        let set_id = state
            .chain_tracked_set_id
            .expect("prospective publication establishes a tracked set");
        assert_eq!(
            state.tracked_object_sets.get(&set_id),
            Some(&vec![first, second])
        );
        assert_eq!(
            state.tracked_set_participants.get(&set_id),
            Some(&vec![(
                PlayerId(0),
                ThisWayCause::OwnerLibraryShuffleSubject
            )])
        );

        let first_resume = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("decline first redirect");
        events.extend(first_resume.events);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert_eq!(state.chain_tracked_set_id, Some(set_id));
        assert!(state.tracked_set_participants.get(&set_id).is_some_and(
            |ledger| ledger.contains(&(PlayerId(0), ThisWayCause::OwnerLibraryShuffleSubject))
        ));
        assert!(
            !events.iter().any(|event| matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    action: crate::types::events::PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )),
            "the first resumed member must retain terminal-shuffle suppression"
        );

        let second_resume =
            apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
                .expect("decline second redirect");
        events.extend(second_resume.events);
        assert_eq!(state.objects[&first].zone, Zone::Library);
        assert_eq!(state.objects[&second].zone, Zone::Library);
        let shuffle_instructions = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::Shuffle,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(
            shuffle_instructions, 1,
            "the resumed chain must execute exactly one terminal Shuffle instruction"
        );
        let shuffled_players: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::PlayerPerformedAction {
                    player_id,
                    action: crate::types::events::PlayerActionKind::ShuffledLibrary,
                    ..
                } => Some(*player_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            shuffled_players,
            vec![PlayerId(0)],
            "the two resumed members must not auto-shuffle before the one terminal shuffle"
        );
    }

    /// Helper: replicates the shock-land-in-library scaffolding used across
    /// the resume-loop tests below.
    #[cfg(test)]
    fn add_shock_in_library_for_test(state: &mut GameState, id: u64, owner: PlayerId) -> ObjectId {
        use crate::game::game_object::GameObject;
        use crate::types::ability::{
            AbilityCost, AbilityDefinition, AbilityKind, ReplacementDefinition, ReplacementMode,
        };
        use crate::types::replacements::ReplacementEvent;

        let obj_id = ObjectId(id);
        let mut obj = GameObject::new(
            obj_id,
            CardId(id),
            owner,
            format!("Shock {id}"),
            Zone::Library,
        );
        let repl = ReplacementDefinition::new(ReplacementEvent::Moved)
            .mode(ReplacementMode::MayCost {
                cost: AbilityCost::PayLife {
                    amount: QuantityExpr::Fixed { value: 2 },
                },
                decline: Some(Box::new(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::SetTapState {
                        target: TargetFilter::SelfRef,
                        scope: EffectScope::Single,
                        state: TapStateChange::Tap,
                    },
                ))),
            })
            .valid_card(TargetFilter::SelfRef);
        obj.replacement_definitions = vec![repl].into();
        state.objects.insert(obj_id, obj);
        state
            .players
            .iter_mut()
            .find(|p| p.id == owner)
            .unwrap()
            .library
            .push_back(obj_id);
        obj_id
    }

    /// CR 614.12b + CR 614.1c: Pay the first shock-land's life cost, decline
    /// the second. Both lands must end up on the battlefield; the first
    /// untapped (paid), the second tapped (declined); life dropped by exactly
    /// 2 (cost of the first only).
    #[test]
    fn multi_target_change_zone_paying_first_shock_then_declining_second() {
        use crate::game::engine::apply_as_current;
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        let shock_a = add_shock_in_library_for_test(&mut state, 601, PlayerId(0));
        let shock_b = add_shock_in_library_for_test(&mut state, 602, PlayerId(0));
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        let life_before = state.players[0].life;

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(shock_a), TargetRef::Object(shock_b)],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 101.4c: the sweep consulted both shocks and P0 holds both
        // decisions; P0 makes shock_a's first (announcement order).
        answer_decision_order(&mut state, PlayerId(0), &[shock_a, shock_b], shock_a);
        // First shock: pay (index 0).
        let _ = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("pay first shock");
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "second shock must prompt after first resolves"
        );
        // Second shock: decline (index 1).
        let _ = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("decline second shock");

        assert_eq!(state.objects[&shock_a].zone, Zone::Battlefield);
        assert_eq!(state.objects[&shock_b].zone, Zone::Battlefield);
        assert!(!state.objects[&shock_a].tapped, "first paid → untapped");
        assert!(state.objects[&shock_b].tapped, "second declined → tapped");
        assert_eq!(
            state.players[0].life,
            life_before - 2,
            "only the first shock's 2 life cost paid"
        );
    }

    /// Regression guard: three sequential `ReplacementChoice` pauses must all
    /// resume. A resume primitive that only fires once would leave the third
    /// shock stranded.
    #[test]
    fn multi_target_change_zone_resume_drives_third_target_with_choice_after_two_chained_pauses() {
        use crate::game::engine::apply_as_current;
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        let s1 = add_shock_in_library_for_test(&mut state, 701, PlayerId(0));
        let s2 = add_shock_in_library_for_test(&mut state, 702, PlayerId(0));
        let s3 = add_shock_in_library_for_test(&mut state, 703, PlayerId(0));
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![
                TargetRef::Object(s1),
                TargetRef::Object(s2),
                TargetRef::Object(s3),
            ],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 101.4c: the sweep consulted all three shocks; P0 holds
        // every decision and orders them (announcement order) before each
        // answer while two or more remain.
        let mut held = vec![s1, s2, s3];
        for _ in 0..3 {
            publish_next_held_decision(&mut state, PlayerId(0), &mut held);
            assert!(
                matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
                "expected ReplacementChoice at each iteration"
            );
            // R4c: the staged ChangeZone owner IS the logical owner; all three
            // members are consulted before any delivery, so the group is
            // retained with its announced members and no delivery occurrence
            // yet. The retained-owner property (not the legacy delivery-drain
            // occurrence count) is what this row guards.
            let group = &staged_change_zone(&state)
                .expect("each pending replacement choice retains the logical owner")
                .logical_zone_change_group;
            assert_eq!(
                group.all_origin_occurrences.len(),
                0,
                "consultation pauses precede every delivery"
            );
            let _ = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
                .expect("decline shock");
        }

        for shock in [s1, s2, s3] {
            assert_eq!(
                state.objects[&shock].zone,
                Zone::Battlefield,
                "shock {:?} must end up on the battlefield",
                shock
            );
            assert!(state.objects[&shock].tapped);
        }
        assert!(state.active_change_zone_frame().is_none());
    }

    /// CR 608.2c (issue #1093 review): every member of a targeted multi-object
    /// `ChangeZone` that pauses on a per-permanent replacement CHOICE is
    /// delivered by the replacement resume, NOT by the iteration drain's
    /// `remaining` loop. The moved count must still include each such in-flight
    /// member so a downstream `QuantityRef::EventContextAmount` ("create/draw
    /// that many") sees the full total. Three shocks each pause then enter the
    /// battlefield (declined → tapped); `last_effect_count` must be `Some(3)` —
    /// without the in-flight accounting the paused members are uncounted (the
    /// move never returns `Done` in `remaining`), undercounting to `Some(0)`.
    #[test]
    fn targeted_multi_change_zone_counts_replacement_paused_members() {
        use crate::game::engine::apply_as_current;
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        let s1 = add_shock_in_library_for_test(&mut state, 901, PlayerId(0));
        let s2 = add_shock_in_library_for_test(&mut state, 902, PlayerId(0));
        let s3 = add_shock_in_library_for_test(&mut state, 903, PlayerId(0));
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![
                TargetRef::Object(s1),
                TargetRef::Object(s2),
                TargetRef::Object(s3),
            ],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // Each shock pauses on its `Moved` replacement; decline (index 1) so it
        // still enters the battlefield (tapped) — i.e. it reaches the destination.
        // CR 101.4c: the sweep consulted all three, and P0 orders
        // its held decisions (announcement order) while two or more remain.
        let mut held = vec![s1, s2, s3];
        for _ in 0..3 {
            publish_next_held_decision(&mut state, PlayerId(0), &mut held);
            assert!(
                matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
                "expected a ReplacementChoice pause for each member"
            );
            let _ = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
                .expect("decline shock");
        }

        assert!(state.active_change_zone_frame().is_none());
        for shock in [s1, s2, s3] {
            assert_eq!(state.objects[&shock].zone, Zone::Battlefield);
        }
        // CR 608.2c: all three relocated members counted, despite each being
        // delivered by the replacement resume rather than the iteration drain.
        assert_eq!(
            state.last_effect_count,
            Some(3),
            "moved count must include every replacement-paused member"
        );
    }

    /// CR 608.2c (issue #1093 review, [HIGH]): a production `ChangeZone -> create
    /// that many` chain whose returns each pause on a per-target replacement
    /// CHOICE must still create the correct number of tokens. The chained
    /// `Token { count: EventContextAmount }` consumer is drained only AFTER the
    /// ChangeZone iteration completes and stamps `last_effect_count`, so it reads
    /// the full post-resume moved count (3), not the stale pre-pause count (0).
    /// Mirrors Vengeful Regrowth ("Return up to three target land cards ... Create
    /// that many ... tokens") when a per-permanent replacement intervenes.
    #[test]
    fn change_zone_then_create_that_many_counts_across_replacement_pause() {
        use crate::game::engine::apply_as_current;
        use crate::types::ability::{PtValue, QuantityExpr, QuantityRef};
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        let s1 = add_shock_in_library_for_test(&mut state, 911, PlayerId(0));
        let s2 = add_shock_in_library_for_test(&mut state, 912, PlayerId(0));
        let s3 = add_shock_in_library_for_test(&mut state, 913, PlayerId(0));
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);

        // Build the chain exactly as the parser produces Vengeful Regrowth:
        //   ChangeZone{Library->Battlefield, [s1,s2,s3]}
        //     └─ Token{name:"Plant", count: EventContextAmount}
        let create_tokens = ResolvedAbility::new(
            Effect::Token {
                attack_requirement: None,
                enters_blocking: None,
                name: "Plant".to_string(),
                power: PtValue::Fixed(4),
                toughness: PtValue::Fixed(2),
                types: vec!["Creature".to_string()],
                colors: vec![],
                keywords: vec![],
                tapped: false,
                count: QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
                owner: TargetFilter::Controller,
                attach_to: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                supertypes: vec![],
                static_abilities: vec![],
                enter_with_counters: vec![],
                additional_members: Vec::new(),
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![
                TargetRef::Object(s1),
                TargetRef::Object(s2),
                TargetRef::Object(s3),
            ],
            ObjectId(100),
            PlayerId(0),
        );
        ability.sub_ability = Some(Box::new(create_tokens));

        // Resolve the production chain. The "that many" consumer must wait
        // until the staged returns finish, including across a save.
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        // CR 101.4c: the sweep consulted all three returns and P0
        // holds every decision; P0 makes them in announcement order, choosing
        // the order while two or more remain.
        let mut held = vec![s1, s2, s3];
        publish_next_held_decision(&mut state, PlayerId(0), &mut held);
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "first returned card must pause on its replacement"
        );

        // Persist the real prompt boundary through the v2 frames-only wire.
        // The wire must carry the paused chain without reintroducing legacy
        // ChangeZone runtime fields onto `GameState`.
        let wire = crate::types::resolution::ResolutionStateWire::from_game_state(state);
        let v2 = serde_json::to_value(&wire).expect("ChangeZone prompt serializes as v2");
        assert!(v2.get("resolution_stack").is_none());
        assert!(v2.get("pending_change_zone_iteration").is_none());
        assert!(v2.get("devour_eligible_snapshot").is_none());
        let wire: crate::types::resolution::ResolutionStateWire =
            serde_json::from_value(v2).expect("v2 ChangeZone prompt deserializes");
        state = wire.into_game_state();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        let plant_count = |state: &GameState| {
            state
                .objects
                .values()
                .filter(|o| o.name == "Plant" && o.zone == Zone::Battlefield)
                .count()
        };

        // Decline each replacement; each returned card still enters (tapped).
        // The first decision was published before the save.
        for answered in 0..3 {
            if answered > 0 {
                publish_next_held_decision(&mut state, PlayerId(0), &mut held);
            }
            assert!(
                matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
                "expected a ReplacementChoice pause per returned member"
            );
            assert_eq!(
                plant_count(&state),
                0,
                "the batch still has a pending return"
            );
            let _ = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
                .expect("decline shock");
        }

        // CR 608.2c: the chained "create that many" ran AFTER the ChangeZone
        // iteration completed and stamped the count, so it created one token per
        // returned card. Pre-fix (continuation drained before the iteration) it
        // would have read a stale count and created the wrong number.
        let plant_tokens = plant_count(&state);
        assert_eq!(
            plant_tokens, 3,
            "create-that-many must see the full post-resume moved count (3), not the stale pre-pause count"
        );
    }

    /// CR 614.12b: covers the parallel fix at
    /// `engine_resolution_choices.rs::EffectZoneChoice` — the multi-card loop
    /// for untargeted "put X cards from your hand onto the battlefield"
    /// patterns must also resume after a per-permanent replacement choice
    /// pauses the loop.
    ///
    /// R4c C6b/C6c: with the producing ability's continuation parked (as a
    /// real prompt always has one), the selection publishes the tracked set
    /// before the pause without writing the moved-object ledger, and the
    /// paused `ChoiceSelected` completion counts arrivals (2 of 3 chosen; the
    /// third is redirected to exile) and stamps that arrival count onto the
    /// chained consumer.
    #[test]
    fn effect_zone_choice_multi_card_with_replacement_choice_processes_all_chosen() {
        use crate::game::engine::apply_as_current;
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        // Construct two shock-style objects in hand and a land in the
        // graveyard. The mixed-origin choice exercises the replacement-pause
        // resume path used by Worldsoul's Rage.
        let shock_a = {
            use crate::game::game_object::GameObject;
            use crate::types::ability::{
                AbilityCost, AbilityDefinition, AbilityKind, ReplacementDefinition, ReplacementMode,
            };
            use crate::types::replacements::ReplacementEvent;
            let oid = ObjectId(801);
            let mut obj = GameObject::new(
                oid,
                CardId(801),
                PlayerId(0),
                "HandShock A".to_string(),
                Zone::Hand,
            );
            let repl = ReplacementDefinition::new(ReplacementEvent::Moved)
                .mode(ReplacementMode::MayCost {
                    cost: AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 2 },
                    },
                    decline: Some(Box::new(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::SetTapState {
                            target: TargetFilter::SelfRef,
                            scope: EffectScope::Single,
                            state: TapStateChange::Tap,
                        },
                    ))),
                })
                .valid_card(TargetFilter::SelfRef);
            obj.replacement_definitions = vec![repl].into();
            state.objects.insert(oid, obj);
            state.players[0].hand.push_back(oid);
            oid
        };
        let shock_b = {
            use crate::game::game_object::GameObject;
            use crate::types::ability::{
                AbilityCost, AbilityDefinition, AbilityKind, ReplacementDefinition, ReplacementMode,
            };
            use crate::types::replacements::ReplacementEvent;
            let oid = ObjectId(802);
            let mut obj = GameObject::new(
                oid,
                CardId(802),
                PlayerId(0),
                "HandShock B".to_string(),
                Zone::Hand,
            );
            let repl = ReplacementDefinition::new(ReplacementEvent::Moved)
                .mode(ReplacementMode::MayCost {
                    cost: AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 2 },
                    },
                    decline: Some(Box::new(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::SetTapState {
                            target: TargetFilter::SelfRef,
                            scope: EffectScope::Single,
                            state: TapStateChange::Tap,
                        },
                    ))),
                })
                .valid_card(TargetFilter::SelfRef);
            obj.replacement_definitions = vec![repl].into();
            state.objects.insert(oid, obj);
            state.players[0].hand.push_back(oid);
            oid
        };
        let graveyard_land = create_object(
            &mut state,
            CardId(803),
            PlayerId(0),
            "Graveyard Land".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&graveyard_land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        // C6c discriminator: the third chosen card is chosen but never arrives.
        // A mandatory `Moved` replacement redirects its battlefield entry to
        // exile, so `ChoiceSelected` must count the two arrivals and NOT
        // `chosen.len()` (3).
        state
            .objects
            .get_mut(&graveyard_land)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .mode(ReplacementMode::Mandatory)
                    .valid_card(TargetFilter::SelfRef)
                    .destination_zone(Zone::Battlefield)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::ChangeZone {
                            actor: crate::types::ability::LibraryInstructionActor::Controller,
                            library_shuffle: Default::default(),
                            origin: None,
                            destination: Zone::Exile,
                            target: TargetFilter::SelfRef,
                            owner_library: false,
                            enter_transformed: false,
                            enters_under: None,
                            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                            enters_attacking: false,
                            up_to: false,
                            enter_with_counters: vec![],
                            conditional_enter_with_counters: vec![],
                            face_down_profile: None,
                            enters_modified_if: None,
                        },
                    )),
            );
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);

        // Park the engine in EffectZoneChoice manually — there is no
        // canonical card that emits this exact prompt with both shocks
        // present, so the test drives the resume path directly.
        state.waiting_for = WaitingFor::EffectZoneChoice {
            prior_choices: Default::default(),
            performed_by: None,
            player: PlayerId(0),
            cards: vec![shock_a, shock_b, graveyard_land],
            count: 3,
            min_count: 0,
            up_to: true,
            source_id: ObjectId(100),
            effect_kind: EffectKind::ChangeZone,
            zone: Zone::Hand,
            destination: Some(Zone::Battlefield),
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enter_transformed: false,
            enters_under_player: None,
            enters_attacking: false,
            owner_library: false,
            track_exiled_by_source: false,
            face_down_in_exile: crate::types::ability::ExileConcealment::Public,
            face_down_profile: None,
            with_entry_effect: None,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            count_param: 0,
            library_position: None,
            library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
            mass_library_order: None,
            is_cost_payment: false,
            enters_modified_if: None,
            duration: None,
            privacy_zones: None,
            entry_withheld: None,
        };

        // A real `EffectZoneChoice` prompt is raised while the producing
        // ability's continuation is parked, and the selection publishes the
        // tracked set only for an active continuation
        // (`engine_resolution_choices.rs:9274`). Park the directly constructed
        // tracked-set consumer from the plan's C6b row so the publication path
        // runs and the completed choice can stamp its arrival count onto it.
        state.push_ability_continuation(crate::types::resolution::AbilityContinuationFrame {
            pending: crate::types::game_state::PendingContinuation::new(
                Box::new(ResolvedAbility::new(
                    Effect::CompletePlayerAction {
                        parent_kind: EffectKind::PutCounter,
                        action: crate::types::events::PlayerActionKind::AcceptedOptionalEffect,
                        required_result: crate::types::ability::EffectResolutionResult {
                            cause: ThisWayCause::Returned,
                            count: 2,
                        },
                    },
                    Vec::new(),
                    ObjectId(100),
                    PlayerId(0),
                )),
                &state,
            ),
            choose_zone_trigger_context: None,
        });

        let _ = apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![shock_a, shock_b, graveyard_land],
            },
        )
        .expect("select all three cards");

        // C6b: the pre-pause tracked set is published at selection and the
        // moved-object ledger is NOT written from the selected ids.
        let tracked = state
            .chain_tracked_set_id
            .expect("selection publishes the tracked set before the pause");
        let published = state
            .tracked_object_sets
            .get(&tracked)
            .expect("the published set is retained");
        for chosen in [shock_a, shock_b, graveyard_land] {
            assert!(
                published.contains(&chosen),
                "the pre-pause tracked set holds every chosen card"
            );
            assert!(
                !state.last_zone_changed_ids.contains(&chosen),
                "the moved ledger is not written from the selection"
            );
        }
        // CR 101.4c: the sweep consulted all three chosen cards (the land's
        // mandatory redirect needs no choice); P0 holds both shocks' decisions
        // and makes shock_a's first (announcement order).
        answer_decision_order(&mut state, PlayerId(0), &[shock_a, shock_b], shock_a);
        // First shock prompts; decline it (index 1 → tap).
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "first shock should prompt, got {:?}",
            state.waiting_for
        );
        let _ = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("decline first hand shock");
        // Discriminator: second shock must also prompt — pre-fix, the
        // EffectZoneChoice loop returned after the first NeedsChoice and
        // shock_b would have stayed in hand.
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "second shock must prompt via resume, got {:?}",
            state.waiting_for
        );
        let resumed = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("decline second hand shock");

        assert_eq!(state.objects[&shock_a].zone, Zone::Battlefield);
        assert_eq!(state.objects[&shock_b].zone, Zone::Battlefield);
        assert_eq!(
            state.objects[&graveyard_land].zone,
            Zone::Exile,
            "the redirecting replacement keeps the chosen land out of the destination"
        );
        assert!(state.active_change_zone_frame().is_none());
        // C6c: the paused `ChoiceSelected` completion counts arrivals among the
        // chosen cards, so the redirected land is excluded: 2, not
        // `chosen.len()` (3).
        assert_eq!(
            state.last_effect_count,
            Some(2),
            "the paused ChoiceSelected policy counts arrivals among the chosen"
        );
        // The completion's this-way stamp uses that same arrival count: the
        // chained consumer requires `{Returned, 2}`, so it publishes exactly
        // once. A `chosen.len()` stamp (3) would satisfy nothing and drop it.
        assert_eq!(
            resumed
                .events
                .iter()
                .filter(|event| matches!(
                    event,
                    crate::types::events::GameEvent::PlayerPerformedAction {
                        action: crate::types::events::PlayerActionKind::AcceptedOptionalEffect,
                        ..
                    }
                ))
                .count(),
            1,
            "the chained consumer fires once from the arrival-count stamp"
        );
        assert_eq!(
            resumed
                .events
                .iter()
                .filter(|event| matches!(
                    event,
                    crate::types::events::GameEvent::EffectResolved {
                        kind: EffectKind::ChangeZone,
                        ..
                    }
                ))
                .count(),
            1,
            "the staged choice family emits one ChangeZone resolution"
        );
    }

    /// C10 (this-way stamp): the staged `ChangeZonePopulationSettled` completion
    /// stamps the arrival count onto an active `CompletePlayerAction`
    /// continuation. This is a bounded structural unit: the Vengeful
    /// Regrowth/Rise fixtures carry no such continuation, so
    /// `stamp_active_player_action_completion` is a production no-op there.
    #[test]
    fn staged_change_zone_completion_stamps_the_complete_player_action_arrival_count() {
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(9_900);
        let required = EffectResolutionResult {
            cause: ThisWayCause::Returned,
            count: 3,
        };
        let chain = ResolvedAbility::new(
            Effect::CompletePlayerAction {
                parent_kind: EffectKind::ChangeZone,
                action: crate::types::events::PlayerActionKind::AcceptedOptionalEffect,
                required_result: required,
            },
            Vec::new(),
            source,
            PlayerId(0),
        );
        state.push_ability_continuation(AbilityContinuationFrame {
            pending: PendingContinuation::new(Box::new(chain), &state),
            choose_zone_trigger_context: None,
        });

        let completion = BatchCompletion::ChangeZonePopulationSettled {
            tail: Box::new(ChangeZoneBatchTail {
                group_id: crate::types::identifiers::LogicalZoneChangeGroupId(1),
                effect_kind: EffectKind::ChangeZone,
                source_id: source,
                controller: PlayerId(0),
                destination: Zone::Battlefield,
                count: ChangeZoneCountPolicy::MassAllMembers,
                pending_return_result_producer: None,
                own_exile_links: crate::types::game_state::OwnExileLinkSettlement::Retain,
                entry_collector: Default::default(),
                arrangement: ChangeZoneArrangementPlan::OrdinaryDelivery,
            }),
            settled: Some(ChangeZoneSettled {
                policy_count: 3,
                arrival_count: 3,
                records: vec![],
            }),
        };
        let mut events = Vec::new();
        let _ = crate::game::engine_resolution_choices::run_batch_completion(
            &mut state,
            completion,
            &mut events,
        );

        assert_eq!(
            state
                .active_ability_continuation()
                .expect("the completion leaves the continuation active")
                .chain
                .context
                .prior_effect_result,
            Some(required),
            "the settled arrival count is stamped onto the CompletePlayerAction node"
        );
        assert!(
            crate::game::effects::complete_player_action::succeeded(
                &state.active_ability_continuation().unwrap().chain
            ),
            "the stamped result satisfies the continuation's requirement"
        );
    }

    /// CR 110.2a: Only `ControllerRef::You` is supported at runtime today.
    /// Any other variant on `enters_under` must surface as `EffectError::
    /// InvalidParam` from the resolver entry — the resolver MUST NOT silently
    /// pick a `PlayerId` for an unsupported variant. This guards the strict-
    /// fail branch added when the field was lifted from `bool` to
    /// `Option<ControllerRef>`. The test drives the engine through the
    /// resolver (not a shape-only construction) so a future regression that
    /// short-circuits the match is caught.
    #[test]
    fn resolver_strict_fails_on_opponent_controller_ref_with_cr_110_2a_annotation() {
        let mut state = GameState::new_two_player(7);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Stolen Creature".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                // CR 110.2a: deliberately use an unsupported variant to drive
                // the strict-fail branch.
                enters_under: Some(ControllerRef::Opponent),
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        let err = resolve(&mut state, &ability, &mut events)
            .expect_err("resolver must reject unsupported ControllerRef variants");
        let msg = err.to_string();
        assert!(
            msg.contains("CR 110.2a"),
            "error must cite CR 110.2a, got {msg}"
        );
        assert!(
            msg.contains("Opponent"),
            "error must name the offending variant, got {msg}"
        );
        // Object must not have moved.
        assert_eq!(state.objects[&obj_id].zone, Zone::Graveyard);
    }

    /// CR 701.17c + CR 608.2c: Issue #1298 — Terra, Magical Adept's
    /// "Put up to one enchantment card milled this way into your hand" must
    /// scope `EffectZoneChoice` to the milled cards, not battlefield
    /// enchantments.
    #[test]
    fn tracked_set_filtered_milled_enchantment_offers_only_milled_cards() {
        use crate::game::effects::resolve_ability_chain;
        use crate::types::ability::{TypeFilter, TypedFilter};
        use crate::types::card_type::CoreType;
        use crate::types::game_state::WaitingFor;

        fn mark_enchantment(state: &mut GameState, id: ObjectId) {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Enchantment);
        }

        let mut state = GameState::new_two_player(42);

        // Library top-first: one enchantment + four instants within the milled top-5.
        let milled_enchantment = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Milled Aura".to_string(),
            Zone::Library,
        );
        mark_enchantment(&mut state, milled_enchantment);
        for i in 0..4 {
            create_object(
                &mut state,
                CardId(i + 2),
                PlayerId(0),
                format!("Instant {i}"),
                Zone::Library,
            );
        }
        for i in 0..5 {
            create_object(
                &mut state,
                CardId(i + 10),
                PlayerId(0),
                format!("Padding {i}"),
                Zone::Library,
            );
        }

        // Trap: a battlefield enchantment matches the inner type filter but
        // is NOT among the milled cards.
        let battlefield_enchantment = create_object(
            &mut state,
            CardId(99),
            PlayerId(0),
            "Battlefield Aura".to_string(),
            Zone::Battlefield,
        );
        mark_enchantment(&mut state, battlefield_enchantment);

        let put_sub = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Hand,
                target: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter: Box::new(TargetFilter::Typed(TypedFilter::new(
                        TypeFilter::Enchantment,
                    ))),
                    caused_by: None,
                },
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let ability = ResolvedAbility::new(
            Effect::Mill {
                count: QuantityExpr::Fixed { value: 5 },
                target: TargetFilter::Controller,
                destination: Zone::Graveyard,
                position: crate::types::ability::LibraryPosition::Top,
            },
            vec![TargetRef::Player(PlayerId(0))],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(put_sub);

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        let WaitingFor::EffectZoneChoice {
            cards, destination, ..
        } = &state.waiting_for
        else {
            panic!(
                "expected EffectZoneChoice for the put-from-milled clause, got {:?}",
                state.waiting_for
            );
        };

        assert!(
            cards.contains(&milled_enchantment),
            "the milled enchantment must be offered; offered = {cards:?}"
        );
        assert!(
            !cards.contains(&battlefield_enchantment),
            "a battlefield enchantment must NEVER be offered — selection is \
             scoped to the milled tracked set (issue #1298); offered = {cards:?}"
        );
        assert_eq!(
            *destination,
            Some(Zone::Hand),
            "the chosen milled card moves to hand"
        );
    }

    /// Regression test for issue #2382: a DFC that enters the battlefield
    /// transformed (front face = non-PW, back face = PW with loyalty 3) must
    /// enter with the correct loyalty counters so the layer system derives
    /// the right loyalty and the planeswalker survives its own -1 activation.
    #[test]
    fn enter_transformed_seeds_back_face_loyalty_counters() {
        use crate::game::game_object::BackFaceData;
        use crate::types::ability::TargetRef;
        use crate::types::card_type::{CardType, CoreType};
        use crate::types::mana::ManaCost;

        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Sorin of House Markov".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&obj_id).unwrap();
            // Front face: Vampire, no loyalty
            obj.card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Vampire".to_string()],
            };
            obj.set_loyalty(None);
            obj.base_characteristics_initialized = true;
            // Back face: Sorin, Ravenous Neonate — planeswalker with loyalty 3
            obj.back_face = Some(BackFaceData {
                is_swap_snapshot: false,
                trigger_printed_origins: Vec::new(),
                name: "Sorin, Ravenous Neonate".to_string(),
                power: None,
                toughness: None,
                loyalty: Some(3),
                printed_loyalty: Some(PrintedLoyalty::Fixed(3)),
                defense: None,
                card_types: CardType {
                    supertypes: vec![],
                    core_types: vec![CoreType::Planeswalker],
                    subtypes: vec!["Sorin".to_string()],
                },
                mana_cost: ManaCost::default(),
                keywords: vec![],
                abilities: vec![],
                trigger_definitions: Default::default(),
                replacement_definitions: Default::default(),
                static_definitions: Default::default(),
                color: vec![],
                printed_ref: None,
                modal: None,
                additional_cost: None,
                strive_cost: None,
                casting_restrictions: vec![],
                casting_options: vec![],
                layout_kind: None,
                parse_warnings: vec![],
            });
        }

        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Exile),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: true,
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(obj_id)],
            obj_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).ok();
        crate::game::layers::flush_layers(&mut state);

        let obj = state.objects.get(&obj_id).expect("object on battlefield");
        assert_eq!(
            obj.zone,
            Zone::Battlefield,
            "Sorin must be on the battlefield"
        );
        assert!(obj.transformed, "Sorin must show back face");
        assert_eq!(
            obj.counters(Reader::Outside)
                .get(&CounterType::Loyalty)
                .copied()
                .unwrap_or(0),
            3,
            "back-face loyalty counters must be seeded (issue #2382)"
        );
        assert_eq!(
            obj.loyalty(Reader::Outside),
            Some(3),
            "layer-derived loyalty must equal the seeded loyalty counters"
        );
    }

    /// CR 110.2a: A permanent whose own self-replacement says it "enters under
    /// the control of an opponent of your choice" enters the battlefield under
    /// the opponent's control — not its owner's. Drives the real ChangeZone
    /// pipeline: the entering object carries the `Moved` / `enters_under =
    /// Opponent` replacement that `oracle_replacement` emits for Xantcha,
    /// Sleeper Agent et al., and the replacement step stamps the ZoneChange's
    /// controller_override before the entry completes (before ETB triggers).
    #[test]
    fn self_enters_under_opponent_replacement_routes_control_to_opponent() {
        use crate::types::ability::{ControllerRef, ReplacementDefinition};
        use crate::types::card_type::CoreType;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(7);

        // Xantcha-style creature in player 0's hand, carrying the self-ETB
        // controller-override replacement on itself.
        let obj = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Xantcha, Sleeper Agent".to_string(),
            Zone::Hand,
        );
        {
            let o = state.objects.get_mut(&obj).unwrap();
            o.card_types.core_types.push(CoreType::Creature);
            o.replacement_definitions.push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .valid_card(TargetFilter::SelfRef)
                    .destination_zone(Zone::Battlefield)
                    .enters_under(ControllerRef::Opponent),
            );
        }

        // Seed player 0 explicitly as a cast path does. The self-replacement
        // must still flip control to the sole opponent, player 1.
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Hand),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: Some(ControllerRef::You),
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(obj)],
            ObjectId(999),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&obj].zone,
            Zone::Battlefield,
            "permanent entered the battlefield"
        );
        assert_eq!(
            state.objects[&obj].controller,
            PlayerId(1),
            "CR 110.2a: enters under the opponent's control, not its owner's"
        );
    }

    /// CR 614.12a: with multiple eligible opponents, a self-entry controller
    /// replacement pauses before the physical move and delivers directly under
    /// the chosen opponent's control.
    #[test]
    fn self_enters_under_opponent_choice_is_pre_entry_and_honors_selection() {
        use crate::types::ability::{ControllerRef, ReplacementDefinition};
        use crate::types::card_type::CoreType;
        use crate::types::format::FormatConfig;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new(FormatConfig::standard(), 3, 7);
        let obj = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Xantcha, Sleeper Agent".to_string(),
            Zone::Hand,
        );
        {
            let object = state.objects.get_mut(&obj).unwrap();
            object.card_types.core_types.push(CoreType::Creature);
            object.replacement_definitions.push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .valid_card(TargetFilter::SelfRef)
                    .destination_zone(Zone::Battlefield)
                    .enters_under(ControllerRef::Opponent),
            );
        }
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Hand),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(obj)],
            ObjectId(999),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&obj].zone, Zone::Hand);
        assert!(matches!(
            &state.waiting_for,
            crate::types::game_state::WaitingFor::EntryControllerChoice {
                player: PlayerId(0),
                candidates,
            } if candidates == &vec![PlayerId(1), PlayerId(2)]
        ));

        apply_as_current(
            &mut state,
            GameAction::ChooseEntryController {
                opponent: PlayerId(2),
            },
        )
        .unwrap();

        assert_eq!(state.objects[&obj].zone, Zone::Battlefield);
        assert_eq!(state.objects[&obj].controller, PlayerId(2));
    }

    /// Resolves a `TrackedSetFiltered` creature-you-control move for P0 over the chosen members of
    /// (P0 pile creature, P1 pile creature, P1 battlefield creature); returns every one's zone.
    fn mixed_tracked_set_run(
        format: crate::types::format::FormatConfig,
        members: &[usize],
    ) -> (Zone, Zone, Zone) {
        let mut state = GameState::new(format, 2, 1);
        let pile = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Pile P0".to_string(),
            Zone::Graveyard,
        );
        let pile1 = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Pile P1".to_string(),
            Zone::Graveyard,
        );
        let theirs = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Theirs".to_string(),
            Zone::Battlefield,
        );
        for id in [pile, pile1, theirs] {
            state.objects.get_mut(&id).unwrap().card_types.core_types = vec![CoreType::Creature];
        }
        let set_id = TrackedSetId(state.next_tracked_set_id);
        state.next_tracked_set_id += 1;
        let all = [pile, pile1, theirs];
        state
            .tracked_object_sets
            .insert(set_id, members.iter().map(|&i| all[i]).collect());
        state.chain_tracked_set_id = Some(set_id);
        let filter = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: Some(crate::types::ability::ControllerRef::You),
            properties: vec![],
        });
        let ability = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: None,
                destination: Zone::Hand,
                target: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter: Box::new(filter),
                    caused_by: None,
                },
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();
        (
            state.objects[&pile].zone,
            state.objects[&pile1].zone,
            state.objects[&theirs].zone,
        )
    }

    /// A tracked set spanning two zones is judged per member by the zone it is in.
    #[test]
    fn a_mixed_tracked_set_is_judged_per_member_zone() {
        use crate::types::format::FormatConfig;
        let all = [0, 1, 2];
        assert_eq!(
            mixed_tracked_set_run(FormatConfig::dandan(), &all),
            (Zone::Hand, Zone::Hand, Zone::Battlefield)
        );
        assert_eq!(
            mixed_tracked_set_run(FormatConfig::standard(), &all),
            (Zone::Hand, Zone::Graveyard, Zone::Battlefield)
        );
        for format in [FormatConfig::dandan(), FormatConfig::standard()] {
            assert_eq!(
                mixed_tracked_set_run(format, &[0, 2]),
                (Zone::Hand, Zone::Graveyard, Zone::Battlefield)
            );
        }
    }

    /// Nexus of Becoming's parsed exile node: "Then you may exile an artifact or
    /// creature card from your hand." — an optional, untargeted
    /// resolution-time pick from P0's hand.
    fn nexus_exile_pick() -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                origin: Some(Zone::Hand),
                destination: Zone::Exile,
                target: TargetFilter::Or {
                    filters: vec![
                        TargetFilter::Typed(
                            TypedFilter::new(TypeFilter::Artifact).controller(ControllerRef::You),
                        ),
                        TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
                    ],
                },
                owner_library: false,
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
                library_shuffle: Default::default(),
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.optional = true;
        ability.target_choice_timing = TargetChoiceTiming::Resolution;
        ability
    }

    /// Aegis Sculptor's parsed exile node: "you may exile two cards from your
    /// graveyard" — an optional exact-two resolution-time pick.
    fn aegis_exile_pick(count: QuantityExpr) -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                origin: Some(Zone::Graveyard),
                destination: Zone::Exile,
                target: TargetFilter::Typed(
                    TypedFilter::card()
                        .controller(ControllerRef::You)
                        .properties(vec![FilterProp::InZone {
                            zone: Zone::Graveyard,
                        }]),
                ),
                owner_library: false,
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
                library_shuffle: Default::default(),
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.optional = true;
        ability.multi_target = Some(MultiTargetSpec::exact(count));
        ability.target_choice_timing = TargetChoiceTiming::Resolution;
        ability
    }

    /// CR 118.12 + CR 118.3 + CR 608.2d: an optional resolution-time zone pick
    /// is impossible exactly when its pool holds fewer eligible objects than it
    /// must take, and for a single pick that verdict is the resolver's own
    /// empty-pool failure. Every other shape keeps its owner.
    ///
    /// Real cards: no printed optional resolution-time pick has the shapes of
    /// cases (e), (f) and (k). They are kept because conjuncts 7 and 8 and the
    /// required minimum mirror `resolve`'s early returns, which complete without
    /// `cost_payment_failed_flag`. Nearest printed cards: (e) Academy Rector's
    /// search put-step, "When this creature dies, you may exile it. If you do,
    /// search your library for an enchantment card, put that card onto the
    /// battlefield, then shuffle." (CR 701.23b); (f) Goblin Welder's slot
    /// return, "{T}: Choose target artifact a player controls and target
    /// artifact card in that player's graveyard. If both targets are still legal
    /// as this ability resolves, that player simultaneously sacrifices the
    /// artifact and returns the artifact card to the battlefield." (CR 608.2b);
    /// (k) Shigeki, Jukai Visionary's channel, "Return X target nonlegendary
    /// cards from your graveyard to your hand." (CR 107.3 + CR 115.6).
    #[test]
    fn optional_zone_pick_is_infeasible_when_an_exact_pick_is_short() {
        // (a) P0's hand holds only a land: nothing to exile.
        let mut state = GameState::new_two_player(42);
        let land = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Plains".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        let pick = nexus_exile_pick();
        assert!(
            optional_zone_pick_is_infeasible(&state, &pick),
            "(a) a hand with no artifact or creature card can't supply the exile"
        );
        let mut resolved = state.clone();
        resolve(&mut resolved, &pick, &mut Vec::new()).unwrap();
        assert!(
            resolved.cost_payment_failed_flag,
            "(a) the same board reaches the resolver's empty-pool failure"
        );
        assert!(
            !matches!(resolved.waiting_for, WaitingFor::EffectZoneChoice { .. }),
            "(a) the resolver opens no choice over the empty pool"
        );
        assert_eq!(resolved.objects[&land].zone, Zone::Hand);

        // Positive control: an artifact card in hand makes the pick possible,
        // and the resolver moves it (single-eligible branch).
        let mut with_artifact = state.clone();
        let artifact = create_object(
            &mut with_artifact,
            CardId(2),
            PlayerId(0),
            "Artifact Card".to_string(),
            Zone::Hand,
        );
        with_artifact
            .objects
            .get_mut(&artifact)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);
        assert!(
            !optional_zone_pick_is_infeasible(&with_artifact, &pick),
            "reach: an artifact card in hand can be exiled"
        );
        let mut moved = with_artifact.clone();
        resolve(&mut moved, &pick, &mut Vec::new()).unwrap();
        assert_eq!(moved.objects[&artifact].zone, Zone::Exile);
        assert!(!moved.cost_payment_failed_flag);

        // Each case below changes one input from (a); none is proven impossible.
        // (b) An up-to pick may choose zero (Journey to the Oracle).
        let mut up_to = nexus_exile_pick();
        if let Effect::ChangeZone { up_to: flag, .. } = &mut up_to.effect {
            *flag = true;
        }
        assert!(!optional_zone_pick_is_infeasible(&state, &up_to), "(b)");
        // (c) "any number" may choose zero (Glorious Protector).
        let mut any_number = nexus_exile_pick();
        any_number.multi_target = Some(MultiTargetSpec::unlimited(0));
        assert!(
            !optional_zone_pick_is_infeasible(&state, &any_number),
            "(c)"
        );
        // (d) An `optional_for` fan-out is decided per accepting player
        // (Carrion Rats).
        let mut fan_out = nexus_exile_pick();
        fan_out.optional_for = Some(OpponentMayScope::AnyPlayer);
        assert!(!optional_zone_pick_is_infeasible(&state, &fan_out), "(d)");
        // (e) The fail-to-find put-step: `Library` + `Any`.
        let mut put_step = nexus_exile_pick();
        if let Effect::ChangeZone { origin, target, .. } = &mut put_step.effect {
            *origin = Some(Zone::Library);
            *target = TargetFilter::Any;
        }
        assert!(!optional_zone_pick_is_infeasible(&state, &put_step), "(e)");
        // (f) A target-slot anaphor names a declared target, not a pool.
        let mut slot = nexus_exile_pick();
        if let Effect::ChangeZone { target, .. } = &mut slot.effect {
            *target = TargetFilter::ParentTargetSlot { index: 0 };
        }
        assert!(!optional_zone_pick_is_infeasible(&state, &slot), "(f)");
        // (g) A bound object is moved, not picked.
        let mut bound = nexus_exile_pick();
        bound.targets = vec![TargetRef::Object(land)];
        assert!(!optional_zone_pick_is_infeasible(&state, &bound), "(g)");
        // (h) A triggered ability evaluated with no trigger event bound abstains
        // (Kodama of the East Tree's pick reads its event)...
        let mut triggered = nexus_exile_pick();
        triggered.set_test_trigger_source_recursive(0, CardId(100));
        assert!(state.current_trigger_event.is_none());
        assert!(
            !optional_zone_pick_is_infeasible(&state, &triggered),
            "(h) no trigger event is bound"
        );
        // ...and decides again once its event is bound: the abstention, not
        // the scan, refused.
        // The bound event is a creature spell resolving onto the battlefield.
        let mut with_event = state.clone();
        with_event.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: ObjectId(100),
            from: Some(Zone::Stack),
            to: Zone::Battlefield,
            record: Box::new(ZoneChangeRecord::test_minimal(
                ObjectId(100),
                Some(Zone::Stack),
                Zone::Battlefield,
            )),
        });
        assert!(
            optional_zone_pick_is_infeasible(&with_event, &triggered),
            "(h) the bound event lets the scan decide"
        );
        // (i) A cast-time target keeps target legality.
        let mut stack_timed = nexus_exile_pick();
        stack_timed.target_choice_timing = TargetChoiceTiming::Stack;
        assert!(
            !optional_zone_pick_is_infeasible(&state, &stack_timed),
            "(i)"
        );

        // (j) Exact N (Aegis Sculptor, "exile two cards from your graveyard"):
        // the required minimum is two whatever the graveyard holds, so neither
        // an empty graveyard nor a single card can supply the exile.
        let empty = GameState::new_two_player(42);
        let exact_two = aegis_exile_pick(QuantityExpr::Fixed { value: 2 });
        let mut graveyard = empty.clone();
        for (cards, impossible) in [(0, true), (1, true), (2, false)] {
            assert_eq!(graveyard.players[0].graveyard.len(), cards);
            assert_eq!(
                optional_zone_pick_is_infeasible(&graveyard, &exact_two),
                impossible,
                "(j) exile two cards from a graveyard of {cards}"
            );
            add_graveyard_card(&mut graveyard);
        }
        // (k) X = 0 takes nothing: the resolved minimum, not the presence of an
        // exact count, decides.
        let mut zero = aegis_exile_pick(QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        });
        zero.chosen_x = Some(0);
        assert!(
            !optional_zone_pick_is_infeasible(&empty, &zero),
            "(k) an X = 0 pick takes nothing and is always possible"
        );
    }

    fn add_graveyard_card(state: &mut GameState) -> ObjectId {
        let card_id = CardId(state.next_object_id);
        create_object(
            state,
            card_id,
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Graveyard,
        )
    }

    /// CR 118.3 + CR 118.12: an already accepted "exile two cards from your
    /// graveyard" that reaches the resolver over one card moves nothing and was
    /// not paid, so its "If you do" rider does not run. A full pool opens the
    /// pick, X = 0 needs no card and succeeds, and a pick that is not part of
    /// an accepted option reports no failed payment.
    #[test]
    fn accepted_short_exact_pick_is_not_paid_and_gates_its_rider() {
        let resolve_pick = |count: QuantityExpr, graveyard_cards: usize, accepted: bool| {
            let mut state = GameState::new_two_player(42);
            for _ in 0..graveyard_cards {
                add_graveyard_card(&mut state);
            }
            create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Island".to_string(),
                Zone::Library,
            );
            let rider = ResolvedAbility::new(
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            )
            .condition(AbilityCondition::effect_performed());
            let mut pick = aegis_exile_pick(count).sub_ability(rider);
            pick.optional = false;
            pick.chosen_x = Some(0);
            pick.context.optional_effect_performed = accepted;
            crate::game::effects::resolve_ability_chain(&mut state, &pick, &mut Vec::new(), 1)
                .expect("the pick resolves");
            state
        };
        let two = || QuantityExpr::Fixed { value: 2 };

        let short = resolve_pick(two(), 1, true);
        assert!(!matches!(
            short.waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ));
        assert_eq!(short.players[0].graveyard.len(), 1, "no card moves");
        assert!(
            short.cost_payment_failed_flag,
            "the exile was not made in full"
        );
        assert!(short.players[0].hand.is_empty(), "the rider does not run");

        let full = resolve_pick(two(), 2, true);
        assert!(
            matches!(
                full.waiting_for,
                WaitingFor::EffectZoneChoice { count: 2, .. }
            ),
            "two cards open the pick, got {:?}",
            full.waiting_for
        );
        assert!(!full.cost_payment_failed_flag);

        let zero = resolve_pick(
            QuantityExpr::Ref {
                qty: QuantityRef::Variable {
                    name: "X".to_string(),
                },
            },
            1,
            true,
        );
        assert!(!zero.cost_payment_failed_flag, "X = 0 needs no card");
        assert_eq!(zero.players[0].hand.len(), 1, "the X = 0 rider runs");

        let not_an_option = resolve_pick(two(), 1, false);
        assert_eq!(not_an_option.players[0].graveyard.len(), 1);
        assert!(!not_an_option.cost_payment_failed_flag);
    }
}

/// CR 108.2 + CR 109.1 + CR 723.3c: zone scans that choose or move CARDS out of
/// exile range over the card population. Each row puts one real Instant card
/// and one non-card copy of a card (the CR 723.3c retained prepare copy's
/// shape: `is_copy`, not a token, an Instant owned by P0) in P0's exile.
#[cfg(test)]
mod exile_card_population_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::MultiTargetSpec;
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::CardId;

    const P0: PlayerId = PlayerId(0);
    const SOURCE: ObjectId = ObjectId(100);

    /// Returns `(state, card, copy)`.
    fn board() -> (GameState, ObjectId, ObjectId) {
        let mut state = GameState::new_two_player(42);
        let mut exiled = Vec::new();
        for (card, name) in [(10, "Exiled Instant"), (11, "Retained Prepare Copy")] {
            let id = create_object(&mut state, CardId(card), P0, name.to_string(), Zone::Exile);
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Instant);
            exiled.push(id);
        }
        let (card, copy) = (exiled[0], exiled[1]);
        state.objects.get_mut(&copy).unwrap().is_copy = true;
        // Reach guard: the copy is a non-card object in P0's exile.
        assert!(state.exile.contains(&copy));
        assert!(!state.objects[&copy].is_represented_by_a_card());
        assert_eq!(state.objects[&copy].owner, P0);
        (state, card, copy)
    }

    fn owned_exiled_instants() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant).properties(vec![
            FilterProp::Owned {
                controller: ControllerRef::You,
            },
            FilterProp::InZone { zone: Zone::Exile },
        ]))
    }

    fn change_zone_all(origin: Zone, destination: Zone, target: TargetFilter) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(origin),
                destination,
                target,
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            SOURCE,
            P0,
        )
    }

    fn assert_card_moved_copy_stayed(state: &GameState, card: ObjectId, copy: ObjectId) {
        assert_eq!(
            state.objects[&card].zone,
            Zone::Hand,
            "the real card moves (reach guard)"
        );
        assert!(state.players[0].hand.contains(&card));
        assert_eq!(
            state.objects[&copy].zone,
            Zone::Exile,
            "the non-card copy is not a card in exile and is not moved"
        );
        assert!(state.exile.contains(&copy));
        assert!(!state.players[0].hand.contains(&copy));
    }

    /// "Return all instant cards you own from exile to your hand": the
    /// filter-scoped mass scan moves the real card and leaves the copy.
    #[test]
    fn exile_card_population_filter_scoped_mass_move_leaves_the_copy() {
        let (mut state, card, copy) = board();
        let ability = change_zone_all(Zone::Exile, Zone::Hand, owned_exiled_instants());
        resolve_all(&mut state, &ability, &mut Vec::new()).unwrap();
        assert_card_moved_copy_stayed(&state, card, copy);
    }

    /// Player-scoped mass move ("all cards you own in exile"): the shared
    /// per-object member authority admits the real card only.
    #[test]
    fn exile_card_population_player_scoped_mass_move_leaves_the_copy() {
        let (mut state, card, copy) = board();
        assert!(change_zone_all_player_scope_member_matches(
            &state.objects[&card],
            P0,
            &[Zone::Exile]
        ));
        let ability = change_zone_all(Zone::Exile, Zone::Hand, TargetFilter::Controller);
        resolve_all(&mut state, &ability, &mut Vec::new()).unwrap();
        assert_card_moved_copy_stayed(&state, card, copy);
    }

    /// CR 110.1 + CR 111.1: the zone-aware population keeps battlefield
    /// tokens — "exile all creatures you control" still moves a token.
    #[test]
    fn exile_card_population_battlefield_mass_move_still_moves_tokens() {
        let mut state = GameState::new_two_player(42);
        let token = create_object(
            &mut state,
            CardId(20),
            P0,
            "Creature Token".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&token).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.is_token = true;
        }
        let ability = change_zone_all(
            Zone::Battlefield,
            Zone::Exile,
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
        );
        resolve_all(&mut state, &ability, &mut Vec::new()).unwrap();
        assert!(
            !state.battlefield.contains(&token),
            "the battlefield token is a member of the creatures-you-control population"
        );
    }

    /// CR 608.2d: a choice of an exiled card announced while the effect is
    /// applied offers the real card only.
    #[test]
    fn exile_card_population_resolution_choice_offers_only_cards() {
        let (mut state, card, copy) = board();
        let mut ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Exile),
                destination: Zone::Hand,
                target: owned_exiled_instants(),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: true,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            SOURCE,
            P0,
        );
        ability.multi_target = Some(MultiTargetSpec::unlimited(0));
        ability.target_choice_timing = TargetChoiceTiming::Resolution;
        resolve(&mut state, &ability, &mut Vec::new()).unwrap();
        match &state.waiting_for {
            WaitingFor::EffectZoneChoice { cards, .. } => {
                assert_eq!(cards, &vec![card], "the copy {copy:?} is not offered");
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }
    }

    /// CR 731.2: the origin scan selects the merged permanent once, not the
    /// absorbed rider as another creature.
    #[test]
    fn resolve_all_scan_skips_absorbed_merge_components() {
        let mut scenario = crate::game::scenario::GameScenario::new();
        let host = scenario.add_creature(P0, "Host", 2, 2).id();
        let rider = scenario.add_creature_to_hand(P0, "Rider", 3, 3).id();
        let mut runner = scenario.build();
        crate::game::merge::merge_object_onto(
            runner.state_mut(),
            rider,
            host,
            crate::game::merge::MergeSide::Bottom,
            &mut Vec::new(),
        );
        let mut ability = change_zone_all(
            Zone::Battlefield,
            Zone::Library,
            TargetFilter::Typed(TypedFilter::creature()),
        );
        if let Effect::ChangeZoneAll {
            library_position, ..
        } = &mut ability.effect
        {
            *library_position = Some(LibraryPosition::Bottom);
        }
        resolve_all(runner.state_mut(), &ability, &mut Vec::new()).unwrap();
        assert!(
            matches!(
                &runner.state().waiting_for,
                WaitingFor::DigRestSplitChoice { cards, .. } if cards.len() == 2
                    && cards.contains(&host) && cards.contains(&rider)
            ),
            "a lone merged permanent uses its component prompt, never the mass owner prompt"
        );
    }

    /// CR 731.3c + CR 111.8 + CR 704.5d (U3, the B3 routed-zone row): the zone
    /// projection scans the zones of what the reader's predicate accepts. The
    /// token-topped survivor was sacrificed and ceased (state-based action), so
    /// the one member of the set no longer exists; its component sits in the
    /// graveyard. With the resolution's provenance the reader finds the
    /// component and routes to `[Graveyard]`; with no reader (E3), or without a
    /// finding, no member is live and there is nothing to route.
    ///
    /// Nearest printed card: Worlds Within Worlds ("Exile all creatures. Each
    /// player may put any number of creature cards from their hand onto the
    /// battlefield. Then put all cards exiled this way into their owners' hands.
    /// Exile Worlds Within Worlds."), whose own cause-bound read cannot show the
    /// finding. SYNTHETIC: the merge, the sacrifice and the carrier are staged by
    /// hand.
    #[test]
    fn tracked_set_member_zones_routes_to_the_component_of_a_ceased_token_survivor() {
        use crate::game::merge_tests::finding::{
            departed_merged, install_chain, reader_effect, sacrifice_effect,
        };
        use crate::types::identifiers::TrackedSetId;
        let mut d = departed_merged(true);
        let mut events = Vec::new();
        crate::game::sba::check_state_based_actions(&mut d.state, &mut events);
        assert!(
            !d.state.objects.contains_key(&d.host),
            "reach guard: the token survivor ceased to exist"
        );
        assert_eq!(
            d.state.objects[&d.rider].zone,
            Zone::Graveyard,
            "reach guard: the component is in the graveyard"
        );
        let reader = install_chain(&mut d.state, vec![sacrifice_effect(), reader_effect()]);
        let filter = TargetFilter::TrackedSet {
            id: TrackedSetId(0),
        };

        assert_eq!(
            tracked_set_member_zones(&d.state, &filter, None),
            None,
            "E3: no reader, no live member, nothing to route"
        );
        assert_eq!(
            tracked_set_member_zones(&d.state, &filter, Some(&reader)),
            Some(vec![Zone::Graveyard]),
            "the reader finds the component and routes to its zone"
        );
    }
}

/// CR 303.4i + CR 608.2c: the take side of a paused untargeted pick's host
/// carrier. No card text is exercised here: these pin the marker gate the
/// integration rows in `aura_explicit_host_entry_legality.rs` drive end to end.
/// Nearest printed card: Liberated Livestock ("For each of those tokens, you may
/// put an Aura card from your hand and/or graveyard onto the battlefield
/// attached to it."), whose end-to-end rows (RS1-RS4 in
/// `liberated_livestock_token_run.rs`) run on its parse.
#[cfg(test)]
mod paused_pick_attach_host_tests {
    use super::take_paused_pick_attach_host;
    use crate::game::game_object::AttachTarget;
    use crate::types::ability::{
        Effect, PendingForwardedZoneResult, QuantityExpr, ResolvedAbility, TargetFilter,
    };
    use crate::types::game_state::{GameState, PendingContinuation};
    use crate::types::identifiers::ObjectId;
    use crate::types::player::PlayerId;

    const PICK: ObjectId = ObjectId(7);
    const HOST: AttachTarget = AttachTarget::Object(ObjectId(11));

    /// Park a frame whose chain head carries `producer`'s forwarded-result
    /// marker (none for `None`) and `host`.
    fn park(state: &mut GameState, producer: Option<ObjectId>, host: Option<AttachTarget>) {
        let mut chain = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
            Vec::new(),
            PICK,
            PlayerId(0),
        );
        chain.context.pending_forwarded_zone_result =
            producer.map(|producer| PendingForwardedZoneResult {
                producer,
                producer_effect: None,
                selected: None,
                group: None,
                source_set: None,
            });
        let mut pending = PendingContinuation::new(Box::new(chain), state);
        pending.search_attach_host = host;
        state.park_ability_continuation(pending);
    }

    fn active_host(state: &GameState) -> Option<AttachTarget> {
        state
            .active_ability_continuation()
            .and_then(|pending| pending.search_attach_host)
    }

    /// No frame: nothing to take.
    #[test]
    fn no_frame_takes_nothing() {
        let mut state = GameState::new_two_player(7);
        assert_eq!(take_paused_pick_attach_host(&mut state, PICK), None);
    }

    /// A marker naming another producer is not this pick's frame: its host
    /// is left where it is.
    #[test]
    fn another_producers_marker_takes_nothing() {
        let mut state = GameState::new_two_player(7);
        park(&mut state, Some(ObjectId(8)), Some(HOST));
        assert_eq!(take_paused_pick_attach_host(&mut state, PICK), None);
        assert_eq!(active_host(&state), Some(HOST));
    }

    /// A host-carrying frame with no marker belongs to another authority (a
    /// search continuation): never taken by a pick's answer.
    #[test]
    fn unmarked_host_carrying_frame_takes_nothing() {
        let mut state = GameState::new_two_player(7);
        park(&mut state, None, Some(HOST));
        assert_eq!(take_paused_pick_attach_host(&mut state, PICK), None);
        assert_eq!(active_host(&state), Some(HOST));
    }

    /// The pick's own frame: its host is taken once, then is gone.
    #[test]
    fn matching_producer_takes_the_host_once() {
        let mut state = GameState::new_two_player(7);
        park(&mut state, Some(PICK), Some(HOST));
        assert_eq!(take_paused_pick_attach_host(&mut state, PICK), Some(HOST));
        assert_eq!(take_paused_pick_attach_host(&mut state, PICK), None);
        assert_eq!(active_host(&state), None);
    }
}
