//! Unified zone-change pipeline.
//!
//! Layer discipline (PLAN §2): `zones.rs` keeps every guard that must hold
//! unconditionally (CR 111.8 token guard, CR 614.1d ETB block, CR 400.7 cleanup,
//! `GameEvent::ZoneChanged` emission); this module owns the "would"-semantics
//! layer (CR 614.1 / 614.6 replacement consult, CR 616.1 choices, CR 614.1c
//! enters-with seeding) plus the CR 303.4f aura-host choice.

use crate::game::engine_replacement::OwedEntrySeat;
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::replacement::{self, ReplacementResult};
use crate::game::zones;
use crate::types::ability::{
    AdditionalCostInstancePayment, AttachCardinality, AttachSelection, CastTimingPermission,
    CostPaidObjectSnapshot, DigRestSplitScope, Duration, Effect, EffectKind, ExileConcealment,
    KickerVariant, LibraryPosition, LibraryShuffleMode, ResolvedAbility, StaticDefinition,
    TargetFilter, TargetRef,
};
use crate::types::counter::CounterType;
use crate::types::events::GameEvent;
use crate::types::game_state::{
    BatchCompletion, BatchDeliveryStage, ChangeZoneArrangementPlan, EnteringAuraAuthority,
    ExileLinkKind, GameState, HeldDecisionPrompt, HeldReplacementDecision,
    LibraryPlacementContinuation, LiminalEntrant, LiminalEntry, LiminalEntryKind,
    LogicalZoneChangeGroup, LogicalZoneChangeTerminalOutcome, MassLibraryOrderBatch,
    MassLibraryOrderMember, MergedCardComponentRoute, PendingBatchDeliveries,
    PendingBatchZoneChangeCause, PendingBatchZoneMoveRequest, PendingComponentDeliveryParent,
    PendingCounterPostAction, PendingLiminalEntryResume, PendingReplacement,
    PendingZoneChangeDelivery, PostReplacementDrainOwner, ReplacementDestructionConsult,
    ReplacementSubtreeBoundary, StagedArrangementStatus, StagedBatchDelivery, StagedBatchMember,
    StagedBatchMemberState, StagedDestroyOperation, StagedDestroyOuterApproval,
    StagedLibraryArrangement, StagedMemberOperation, StagedMemberOutcome, WaitingFor,
    ZoneChangeAnnouncement, ZoneDeliveryExileTracking, ZoneMoveCompletion,
};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use crate::types::format::EntryOwnership;
use crate::types::identifiers::{LogicalZoneChangeGroupId, ObjectId, ObjectIncarnationRef};
use crate::types::keywords::Keyword;
use crate::types::player::PlayerId;
use crate::types::proposed_event::{
    AppliedReplacementKey, CoEntrants, EnterWithGrants, EntrantAbilities, EntryChoices,
    EntryHostRestriction, ProposedEvent, WithEntryEffect,
};
use crate::types::resolution::RetainedBatchOwner;
use crate::types::zones::{EtbTapState, Zone};

use crate::game::effects::change_zone::shuffle_library;
use crate::game::game_object::{AttachTarget, GameObject};
use crate::types::ability::FaceDownProfile;

/// CR 400.11b + CR 614.12: reserve the drafted card's identity while its entry
/// is proposed. Its projected body is visible only to entry consultation.
pub(crate) fn propose_outside_game_card_entry(
    state: &mut GameState,
    source_id: ObjectId,
    controller: PlayerId,
    card: GameObject,
    tapped: bool,
    events: &mut Vec<GameEvent>,
) {
    let entry_ref = card.id;
    let boundary = ReplacementSubtreeBoundary::at(&state.resolution_stack);
    let enter_with_counters = crate::game::printed_cards::intrinsic_etb_counters(&card, None);
    let enter_tapped = if tapped {
        EtbTapState::Tapped
    } else {
        EtbTapState::Unspecified
    };
    state.last_created_token_ids.clear();
    state.liminal_entries.insert(
        entry_ref,
        LiminalEntry {
            blocking_attacker: None,
            name: card.name.clone(),
            object: LiminalEntrant::Card(card),
            source_id,
            controller,
            enters_attacking: false,
            attack_destination: Default::default(),
            attach_to: None,
            sacrifice_at: None,
            remaining_count: 0,
            created_ids: Vec::new(),
            copy_resume: None,
            spec_resume: None,
            enter_tapped,
            enter_with_counters: Vec::new(),
            kind: LiminalEntryKind::OutsideGameCard {
                boundary,
                original: None,
                superseded_replacements: 0,
            },
            replacement_applied: HashSet::new(),
            copy_settlement: None,
        },
    );
    crate::game::engine_replacement::settle_outside_game_entry(
        state,
        entry_ref,
        ProposedEvent::OutsideGameCardEntry {
            entry_ref,
            destination: Zone::Battlefield,
            enter_tapped,
            enter_with_counters,
            enter_with_choices: None,
            controller_override: None,
            enter_as_copy: None,
            applied: HashSet::new(),
        },
        true,
        events,
    );
}

/// CR 707.5 + CR 614.12: consult the acquired copy body at the same reserved
/// identity. The original remains available for the actual card's base values.
pub(crate) fn stage_outside_game_entry_copy(
    state: &mut GameState,
    object_id: ObjectId,
    copy: &crate::types::proposed_event::CopyTokenSpec,
) {
    let Some(entry) = state.liminal_entries.get_mut(&object_id) else {
        return;
    };
    let (
        LiminalEntryKind::OutsideGameCard {
            original,
            superseded_replacements,
            ..
        },
        LiminalEntrant::Card(card),
    ) = (&mut entry.kind, &mut entry.object)
    else {
        return;
    };
    let previous = card.replacement_definitions.clone();
    original.get_or_insert_with(|| Box::new(card.clone()));
    crate::game::effects::token::apply_copiable_values_to_liminal_object(
        card,
        &copy.values,
        &copy.display,
    );
    crate::game::effects::token_copy::apply_immediate_copy_token_modifications_to_object(
        card,
        &copy.additional_modifications,
        &state.all_creature_types,
    );
    *superseded_replacements = previous.len();
    card.replacement_definitions = previous
        .iter_all()
        .chain(card.replacement_definitions.iter_all())
        .cloned()
        .collect();
}

pub(crate) fn prevent_outside_game_card_entry(
    state: &mut GameState,
    entry_ref: ObjectId,
    events: &mut Vec<GameEvent>,
) {
    if let Some(source_id) = state
        .outside_game_card_entry(entry_ref)
        .map(|entry| entry.source_id)
    {
        state.liminal_entries.remove(&entry_ref);
        finalize_outside_game_card_entry(state, None, source_id, events);
    }
}

/// CR 614.6 + CR 303.4f: settle any required pre-entry host before delivery.
pub(crate) fn deliver_outside_game_card_entry(
    state: &mut GameState,
    event: ProposedEvent,
    host: Option<TargetRef>,
    events: &mut Vec<GameEvent>,
) {
    let ProposedEvent::OutsideGameCardEntry {
        entry_ref,
        destination,
        enter_tapped,
        enter_with_counters,
        enter_with_choices,
        controller_override,
        enter_as_copy,
        ..
    } = &event
    else {
        return;
    };
    let entry_ref = *entry_ref;
    let Some(entry) = state.outside_game_card_entry(entry_ref) else {
        return;
    };
    let LiminalEntryKind::OutsideGameCard { boundary, .. } = entry.kind else {
        return;
    };
    let source_id = entry.source_id;
    let controller = controller_override.unwrap_or(entry.controller);
    let mut host = host;
    let mut projected_authority = None;
    if *destination == Zone::Battlefield {
        let mut entrant = entry.object.projected().clone();
        entrant.controller = controller;
        if let EnteringAuraHosts::Hosts {
            legal_targets,
            entrant,
            ..
        } = entering_aura_hosts_projected(state, entry_ref, &entrant, &[])
        {
            host = match (host, legal_targets.as_slice()) {
                (Some(host), targets) if targets.contains(&host) => Some(host),
                (None, [host]) => Some(host.clone()),
                (None, [_, _, ..]) => {
                    state.pending_liminal_entry_resume =
                        Some(PendingLiminalEntryResume::OutsideGameCard {
                            source_id: entry_ref,
                            player: controller,
                            event,
                            boundary,
                        });
                    state.waiting_for = WaitingFor::ReturnAsAuraTarget {
                        player: controller,
                        source_id,
                        returned_id: entry_ref,
                        legal_targets,
                        pending_effect: Box::new(ResolvedAbility::new(
                            Effect::DraftFromSpellbook {
                                destination: Zone::Battlefield,
                                tapped: false,
                                selection: crate::types::ability::SpellbookSelection::Chosen,
                            },
                            Vec::new(),
                            source_id,
                            controller,
                        )),
                    };
                    return;
                }
                _ => {
                    prevent_outside_game_card_entry(state, entry_ref, events);
                    return;
                }
            };
            projected_authority = Some(entrant);
        }
    }
    let entry = state
        .liminal_entries
        .remove(&entry_ref)
        .expect("the consulted entrant is present");
    let LiminalEntryKind::OutsideGameCard { original, .. } = entry.kind else {
        unreachable!()
    };
    // CR 607.2d + CR 614.12a: a chained as-enters answer binds to the
    // liminal entrant. Carry that entrant's choices alongside the proposal's
    // pre-entry answers across the reset and the copy effect's installation.
    let mut entrant = entry.object.into_projected();
    let mut choices = EntryChoices(std::mem::take(&mut entrant.chosen_attributes));
    choices
        .0
        .extend(EntryChoices::of(enter_with_choices).iter().cloned());
    let mut card = original.map_or(entrant, |card| *card);
    card.zone = *destination;
    card.controller = card.owner;
    if *destination == Zone::Battlefield {
        card.reset_for_battlefield_entry(state.turn_number, state.next_timestamp());
        card.controller = controller;
        card.tapped = enter_tapped.resolve(false);
        card.entered_via_ability_source = Some(source_id);
    }
    let owner = card.owner;
    zones::place_new_object(state, card);

    if *destination == Zone::Battlefield {
        crate::game::layers::mark_layers_entered(state, entry_ref);
        install_battlefield_entry_characteristics(
            state,
            entry_ref,
            None,
            Default::default(),
            (!choices.0.is_empty()).then_some(&choices),
            enter_as_copy.as_deref(),
            events,
        );
        if let (Some(host), Some(entrant)) = (host, projected_authority) {
            apply_entering_aura_hosts(
                state,
                entry_ref,
                EnteringAuraHosts::Hosts {
                    controller,
                    legal_targets: vec![host],
                    entrant,
                    judged_on: None,
                },
                events,
            );
        }
        let counters = crate::game::effects::counters::coalesce_entry_counters(
            enter_with_counters
                .iter()
                .cloned()
                .chain(entry.enter_with_counters),
        );
        if !crate::game::engine_replacement::apply_etb_counters(state, entry_ref, &counters, events)
        {
            crate::game::effects::counters::append_pending_counter_post_actions(
                state,
                vec![PendingCounterPostAction::FinalizeOutsideGameCardEntry {
                    object_id: entry_ref,
                    source_id,
                    name: entry.name,
                }],
            );
            return;
        }
    } else if *destination == Zone::Graveyard {
        zones::record_descend_on_graveyard_arrival(state, entry_ref, owner);
    }
    finalize_outside_game_card_entry(state, Some((entry_ref, entry.name)), source_id, events);
}

pub(crate) fn finalize_outside_game_card_entry(
    state: &mut GameState,
    entered: Option<(ObjectId, String)>,
    source_id: ObjectId,
    events: &mut Vec<GameEvent>,
) {
    state.last_created_token_ids.clear();
    if let Some((object_id, name)) = entered {
        let entry_event_start = events.len();
        crate::game::layers::flush_layers(state);
        if zones::record_and_emit_entry_from_no_zone(state, object_id, events).is_some() {
            // The LastCreated slot also names conjured cards.
            crate::game::effects::token::record_last_created_token(state, object_id);
            events.push(GameEvent::ObjectConjured { object_id, name });
            zones::settle_battlefield_entry_observations(state, &events[entry_event_start..]);
        }
    }
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::Conjure,
        source_id,
        subject: None,
    });
}

/// Why this zone change is happening. Determines pipeline engagement (PLAN §3).
///
/// The kind travels with the move request (`ZoneMoveRequest::cause`), and a
/// saved batch request keeps it as `PendingBatchZoneChangeCause`. It is not
/// recorded on `ProposedEvent::ZoneChange` or `ZoneChangeRecord`. The proposed
/// event's `cause` is an optional attribution object, not the kind: it may be
/// the request's source, the moved object itself where a sourceless move needs
/// an anchor, or a redirecting replacement's source.
///
/// The non-exempt variants run the full pipeline (replacement consult + CR 616.1
/// ordering); the exempt variants are pipeline-internal and skip the replacement
/// consult. Each exempt variant carries its CR citation so adding one is a
/// reviewable diff (PLAN §3 "exemptions are data, not a second function").
pub enum ZoneChangeCause {
    /// Resolving effect or ability instruction. `source` feeds
    /// `ProposedEvent::ZoneChange.cause`.
    Effect { source: ObjectId },
    /// Cost payment (delve exile, "as an additional cost" discards/exiles).
    Cost { source: ObjectId },
    /// CR 701.9a: an effect discard or, without a source, a cleanup discard
    /// (CR 514.1). Both consult the outer discard before their zone change.
    Discard {
        source: Option<ObjectId>,
        source_controller: Option<PlayerId>,
    },
    /// CR 608.2n / CR 608.3: post-resolution default move of the spell object
    /// itself (stack.rs). Full pipeline.
    SpellResolutionDefault,
    /// CR 704: state-based action (sba.rs aura/equipment misattach drops,
    /// planeswalker loyalty, etc.). Full pipeline.
    StateBasedAction,
    /// CR 903.9a / CR 903.9b: owner-elected commander return to the command
    /// zone. Mechanically a return-to-zone move, but a named CR class — full
    /// pipeline, NOT exempt.
    CommanderRuleReturn,
    /// CR 121.1: drawing a card — "A player draws a card by putting the top card
    /// of their library into their hand." Drawing IS a Library → Hand zone
    /// change, so it runs the full pipeline (the inner `Moved` consult fires for
    /// any def that scopes to a Hand-destination move). Carries no source object:
    /// the draw-step draw (CR 504.1) is a turn-based action with no causing
    /// object, and effect-driven draws attribute their `Moved` redirects to the
    /// REPLACEMENT's source (see `track_exiled_by_source` flow in delivery), not
    /// to the draw cause — so sourcelessness is correct. NOT exempt.
    ///
    /// `seed_applied` carries the OUTER `ReplacementEvent::Draw` pass's applied
    /// `ReplacementId` set so the inner `Moved` consult does not re-fire a def
    /// that already fired at draw level (CR 614.5: a replacement gets one
    /// opportunity to affect an event "or any modified events that may replace
    /// that event"). This payload lives on the variant — not on `ZoneMoveRequest`
    /// — because `Draw` is the only producer; every other cause would carry a
    /// dead empty set. Built only by [`ZoneMoveRequest::draw`].
    Draw {
        seed_applied: HashSet<AppliedReplacementKey>,
    },
    // ---- exempt causes: pipeline-internal, replacement consult skipped ----
    /// CR 601.2a: "the player first moves that card ... to the stack" — part of
    /// the casting process, not a discrete replaceable event.
    CastingToStack { source: ObjectId },
    /// CR 103.5: pregame opening draws and mulligan returns.
    PregameProcedure,
    /// CR 800.4a: owner left the game; all objects they own leave the game.
    PlayerLeftGame,
    /// CR 730.3d + CR 903.9b-c: a merged permanent's physical components are
    /// delivered by the same pausable replacement-aware batch as other
    /// simultaneous moves. The special delivery shape preserves the component
    /// event's `from: None` observability without exempting it from replacement
    /// consultation.
    MergedComponentRouting,
    /// Debug/admin tooling (engine_debug.rs). Loud by construction.
    DebugCommand,
}

impl ZoneChangeCause {
    /// CR-exempt causes skip the `replace_event` consult (the "would"-semantics
    /// layer) and go straight to delivery. Each is a game *procedure* or a
    /// non-replaceable rules action, not a discrete event that effects watch:
    ///
    /// - `CastingToStack` (CR 601.2a): part of the casting process; no Moved
    ///   replacement targets stack entry.
    /// - `PregameProcedure` (CR 103.5): pregame draws / mulligan shuffles and
    ///   bottom-of-library returns happen before any effect exists to replace.
    /// - `PlayerLeftGame` (CR 800.4a): "This is not a state-based action"; all
    ///   objects the player owns leave the game as a single rules action.
    /// - `DebugCommand`: operator intent is "force the state" (no replacement
    ///   consult; the CR 306.5b / CR 310.4b characteristic counters are still
    ///   installed on a battlefield arrival).
    ///
    /// The unconditional primitive guards (CR 111.8 token, CR 614.1d ETB block,
    /// CR 400.7 cleanup) still run in `zones.rs` delivery for every cause — the
    /// exemption is only of the replacement consult, never of the rules that
    /// must hold for any move (PLAN §2 / §3).
    // Exhaustive match, no wildcard: adding a `ZoneChangeCause` variant must
    // force an explicit consult/exempt decision here (with its CR citation
    // above), not silently inherit a default.
    fn is_exempt(&self) -> bool {
        match self {
            ZoneChangeCause::Effect { .. }
            | ZoneChangeCause::Cost { .. }
            | ZoneChangeCause::Discard { .. }
            | ZoneChangeCause::SpellResolutionDefault
            | ZoneChangeCause::StateBasedAction
            | ZoneChangeCause::CommanderRuleReturn
            // CR 121.1: drawing is a replaceable Library → Hand zone change; it
            // MUST consult `Moved` defs (e.g. a future "cards you would draw are
            // put into exile instead" redirect).
            | ZoneChangeCause::Draw { .. } => false,
            ZoneChangeCause::CastingToStack { .. }
            | ZoneChangeCause::PregameProcedure
            | ZoneChangeCause::PlayerLeftGame
            | ZoneChangeCause::DebugCommand => true,
            // CR 730.3d + CR 903.9c: component moves inherit the original
            // event's applied replacements, then consult any component-specific
            // replacement (including CR 903.9b) through the normal pipeline.
            ZoneChangeCause::MergedComponentRouting => false,
        }
    }
}

/// Destination modifiers — the union of what the pipeline copies need to seed
/// onto the proposed `ZoneChange` before the replacement consult.
#[derive(Default)]
pub struct EntryMods {
    /// CR 614.1c effect seed. Reuses the three-state `EtbTapState`
    /// (`Unspecified` / `Tapped` / `Untapped`) rather than a bool, matching the
    /// pipeline carrier `ProposedEvent::ZoneChange.enter_tapped` and preserving
    /// the Unspecified-vs-Untapped distinction at the request boundary.
    pub enter_tapped: EtbTapState,
    /// CR 508.4: A creature put onto the battlefield attacking joins combat
    /// without being declared as an attacker.
    pub enters_attacking: bool,
    /// CR 712.14a. Genuinely two-valued (enters showing back face or not) — no
    /// Unspecified third state to preserve, unlike `enter_tapped`.
    pub enter_transformed: bool,
    /// CR 110.2a controller override ("enters under your control").
    pub controller_override: Option<PlayerId>,
    /// CR 122.1 + CR 614.1c effect-driven enter-with counters.
    pub enter_with_counters: Vec<(CounterType, u32)>,
    /// CR 708.2a + CR 708.3 face-down entry profile.
    pub face_down_profile: Option<FaceDownProfile>,
    /// CR 608.2c: whether this entry is the producer a following demonstrative
    /// anaphor refers back to. `Silent` unless a producer opted in.
    pub chain_referent: crate::types::zones::ChainReferentIntent,
    /// CR 303.4f pre-resolved aura host.
    pub attach_to: Option<AttachTarget>,
    /// CR 608.2c: the player performing the instruction that moves the object;
    /// seeded onto `ProposedEvent::ZoneChange.performed_by` so delivery records
    /// who exiled it. `None` when no player performs the move.
    pub performed_by: Option<PlayerId>,
    /// The player whose action decides entry ownership under
    /// `EntryOwnership::ActorOwns` ([`entry_receiver`]), kept apart from
    /// `performed_by` so recording who performed a move never changes where the
    /// card goes or who owns it. Seeded onto
    /// `ProposedEvent::ZoneChange.ownership_actor` as an explicit
    /// `EntryOwnershipActor`: `None` here is recorded as "no player", and stays
    /// that through a replacement that redirects the move (CR 614.6).
    pub ownership_actor: Option<PlayerId>,
    /// CR 611.2e + CR 614.12: the same-resolution "is/has" effect that applies with the entry
    /// (`ProposedEvent::ZoneChange.with_entry_effect`).
    pub with_entry_effect: Option<Box<WithEntryEffect>>,
    /// CR 303.4f: the instruction's restriction on this Aura entrant's host
    /// (`ProposedEvent::ZoneChange.host_restriction`).
    pub host_restriction: Option<Box<EntryHostRestriction>>,
}

/// CR 608.2c: the two players a zone move can name, passed apart.
/// `performed_by` is recorded as the player who performed the move (who exiled
/// it); `ownership_actor` is the input `EntryOwnership::ActorOwns` reads for the
/// receiving hand and the entering card's owner. An instruction's subject
/// ("that player exiles …") is its performer, while ownership stays with the
/// player whose action the format has always read: the controller of the
/// instruction, or the zone prompt's chooser on the interactive route.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct MoveActors {
    pub performed_by: Option<PlayerId>,
    pub ownership_actor: Option<PlayerId>,
}

impl MoveActors {
    /// A move no player performs (rules processes, raw movers).
    pub(crate) const NONE: Self = Self {
        performed_by: None,
        ownership_actor: None,
    };

    /// A move whose performer is also the ownership input: a draw, a cast, a
    /// land play, a player taking a card into their own hand.
    pub(crate) fn performer_and_owner(player: PlayerId) -> Self {
        Self {
            performed_by: Some(player),
            ownership_actor: Some(player),
        }
    }
}

/// Exile-link context carried through the delivery tail. Replaces the old
/// `track_exiled_by_source: bool` (no-bool rule): duration-bound links and
/// `exiled_by_source` bookkeeping always travel together, so they fold into one
/// struct that also rides in `DeliveryCtx`.
#[derive(Default)]
pub struct ExileLinkSpec {
    /// A host-lifetime duration — `Some(d)` with `d.ends_when_host_leaves_play()`
    /// — installs a return-on-source-leave link; other durations / `None` fall
    /// back to `tracking`.
    pub duration: Option<Duration>,
    /// Resolved controller for a monarch-bounded link. `Some` is captured when
    /// the originating ability resolves; `None` means that duration cannot
    /// create a monarch link.
    pub controller: Option<PlayerId>,
    /// `TrackBySource` records an "exiled with" link; `None` records nothing
    /// unless `duration` requires it.
    pub tracking: ZoneDeliveryExileTracking,
}

/// A request to move a single object through the zone-change pipeline.
///
/// `from` is read from the object's current zone inside `move_object` (every
/// pipeline copy except change_zone already did this).
pub struct ZoneMoveRequest {
    pub object_id: ObjectId,
    pub to: Zone,
    pub cause: ZoneChangeCause,
    pub mods: EntryMods,
    /// Library placement; `None` = zone default. Reuses the existing
    /// `LibraryPosition` enum (`move_to_library_position` is its documented
    /// executor) rather than a parallel index convention.
    pub placement: Option<LibraryPosition>,
    /// CR 701.24a + CR 730.3: `TerminalShuffle` when this move is the move
    /// component of a "shuffle [set] into [library]" operation, whose chained
    /// `Shuffle` randomizes the library afterwards. Carried onto the proposed
    /// event so a merged permanent's components share the transient placement.
    pub library_shuffle: LibraryShuffleMode,
    /// Exile-link context (duration-bound returns + exiled-by-source tracking).
    pub exile_links: ExileLinkSpec,
    /// CR 614.5: replacement definitions already applied to the event or
    /// modified event from which this physical-card move was derived.
    pub replacement_applied: HashSet<AppliedReplacementKey>,
    /// CR 406.3: Mark the object face down if this delivery actually settles in
    /// exile. This is deliberately a delivery modifier, not an effect epilogue:
    /// a later batch member may park on CR 616.1 while earlier members must
    /// already be hidden.
    pub face_down_in_exile: ExileConcealment,
}

impl ZoneMoveRequest {
    fn into_pending(self) -> PendingBatchZoneMoveRequest {
        let cause = match self.cause {
            ZoneChangeCause::Effect { source } => PendingBatchZoneChangeCause::Effect { source },
            ZoneChangeCause::Cost { source } => PendingBatchZoneChangeCause::Cost { source },
            ZoneChangeCause::Discard {
                source,
                source_controller,
            } => PendingBatchZoneChangeCause::Discard {
                source,
                source_controller,
            },
            ZoneChangeCause::SpellResolutionDefault => {
                PendingBatchZoneChangeCause::SpellResolutionDefault
            }
            ZoneChangeCause::StateBasedAction => PendingBatchZoneChangeCause::StateBasedAction,
            ZoneChangeCause::CommanderRuleReturn => {
                PendingBatchZoneChangeCause::CommanderRuleReturn
            }
            ZoneChangeCause::Draw { seed_applied } => {
                PendingBatchZoneChangeCause::Draw { seed_applied }
            }
            ZoneChangeCause::CastingToStack { source } => {
                PendingBatchZoneChangeCause::CastingToStack { source }
            }
            ZoneChangeCause::PregameProcedure => PendingBatchZoneChangeCause::PregameProcedure,
            ZoneChangeCause::PlayerLeftGame => PendingBatchZoneChangeCause::PlayerLeftGame,
            ZoneChangeCause::MergedComponentRouting => {
                PendingBatchZoneChangeCause::MergedComponentRouting
            }
            ZoneChangeCause::DebugCommand => PendingBatchZoneChangeCause::DebugCommand,
        };
        PendingBatchZoneMoveRequest {
            object_id: self.object_id,
            destination: self.to,
            cause,
            enter_tapped: self.mods.enter_tapped,
            enters_attacking: self.mods.enters_attacking,
            enter_transformed: self.mods.enter_transformed,
            controller_override: self.mods.controller_override,
            enter_with_counters: self.mods.enter_with_counters,
            face_down_profile: self.mods.face_down_profile,
            chain_referent: self.mods.chain_referent,
            attach_to: self.mods.attach_to,
            performed_by: self.mods.performed_by,
            ownership_actor: self.mods.ownership_actor.into(),
            with_entry_effect: self.mods.with_entry_effect,
            host_restriction: self.mods.host_restriction,
            library_placement: self.placement,
            library_shuffle: self.library_shuffle,
            exile_duration: self.exile_links.duration,
            exile_controller: self.exile_links.controller,
            exile_tracking: self.exile_links.tracking,
            replacement_applied: self.replacement_applied,
            face_down_in_exile: self.face_down_in_exile,
        }
    }

    /// Borrowed twin of [`Self::into_pending`] for staged entry, which retains
    /// the live requests while freezing their exact serialized context.
    fn to_pending(&self) -> PendingBatchZoneMoveRequest {
        let cause = match &self.cause {
            ZoneChangeCause::Effect { source } => {
                PendingBatchZoneChangeCause::Effect { source: *source }
            }
            ZoneChangeCause::Cost { source } => {
                PendingBatchZoneChangeCause::Cost { source: *source }
            }
            ZoneChangeCause::Discard {
                source,
                source_controller,
            } => PendingBatchZoneChangeCause::Discard {
                source: *source,
                source_controller: *source_controller,
            },
            ZoneChangeCause::SpellResolutionDefault => {
                PendingBatchZoneChangeCause::SpellResolutionDefault
            }
            ZoneChangeCause::StateBasedAction => PendingBatchZoneChangeCause::StateBasedAction,
            ZoneChangeCause::CommanderRuleReturn => {
                PendingBatchZoneChangeCause::CommanderRuleReturn
            }
            ZoneChangeCause::Draw { seed_applied } => PendingBatchZoneChangeCause::Draw {
                seed_applied: seed_applied.clone(),
            },
            ZoneChangeCause::CastingToStack { source } => {
                PendingBatchZoneChangeCause::CastingToStack { source: *source }
            }
            ZoneChangeCause::PregameProcedure => PendingBatchZoneChangeCause::PregameProcedure,
            ZoneChangeCause::PlayerLeftGame => PendingBatchZoneChangeCause::PlayerLeftGame,
            ZoneChangeCause::MergedComponentRouting => {
                PendingBatchZoneChangeCause::MergedComponentRouting
            }
            ZoneChangeCause::DebugCommand => PendingBatchZoneChangeCause::DebugCommand,
        };
        PendingBatchZoneMoveRequest {
            object_id: self.object_id,
            destination: self.to,
            cause,
            enter_tapped: self.mods.enter_tapped,
            enters_attacking: self.mods.enters_attacking,
            enter_transformed: self.mods.enter_transformed,
            controller_override: self.mods.controller_override,
            enter_with_counters: self.mods.enter_with_counters.clone(),
            face_down_profile: self.mods.face_down_profile.clone(),
            chain_referent: self.mods.chain_referent,
            attach_to: self.mods.attach_to,
            performed_by: self.mods.performed_by,
            ownership_actor: self.mods.ownership_actor.into(),
            with_entry_effect: self.mods.with_entry_effect.clone(),
            host_restriction: self.mods.host_restriction.clone(),
            library_placement: self.placement.clone(),
            library_shuffle: self.library_shuffle,
            exile_duration: self.exile_links.duration.clone(),
            exile_controller: self.exile_links.controller,
            exile_tracking: self.exile_links.tracking,
            replacement_applied: self.replacement_applied.clone(),
            face_down_in_exile: self.face_down_in_exile,
        }
    }

    fn from_pending(pending: PendingBatchZoneMoveRequest) -> Self {
        let cause = match pending.cause {
            PendingBatchZoneChangeCause::Effect { source } => ZoneChangeCause::Effect { source },
            PendingBatchZoneChangeCause::Cost { source } => ZoneChangeCause::Cost { source },
            PendingBatchZoneChangeCause::Discard {
                source,
                source_controller,
            } => ZoneChangeCause::Discard {
                source,
                source_controller,
            },
            PendingBatchZoneChangeCause::SpellResolutionDefault => {
                ZoneChangeCause::SpellResolutionDefault
            }
            PendingBatchZoneChangeCause::StateBasedAction => ZoneChangeCause::StateBasedAction,
            PendingBatchZoneChangeCause::CommanderRuleReturn => {
                ZoneChangeCause::CommanderRuleReturn
            }
            PendingBatchZoneChangeCause::Draw { seed_applied } => {
                ZoneChangeCause::Draw { seed_applied }
            }
            PendingBatchZoneChangeCause::CastingToStack { source } => {
                ZoneChangeCause::CastingToStack { source }
            }
            PendingBatchZoneChangeCause::PregameProcedure => ZoneChangeCause::PregameProcedure,
            PendingBatchZoneChangeCause::PlayerLeftGame => ZoneChangeCause::PlayerLeftGame,
            PendingBatchZoneChangeCause::MergedComponentRouting => {
                ZoneChangeCause::MergedComponentRouting
            }
            PendingBatchZoneChangeCause::DebugCommand => ZoneChangeCause::DebugCommand,
        };
        Self {
            object_id: pending.object_id,
            to: pending.destination,
            cause,
            mods: EntryMods {
                enter_tapped: pending.enter_tapped,
                enters_attacking: pending.enters_attacking,
                enter_transformed: pending.enter_transformed,
                controller_override: pending.controller_override,
                enter_with_counters: pending.enter_with_counters,
                face_down_profile: pending.face_down_profile,
                chain_referent: pending.chain_referent,
                attach_to: pending.attach_to,
                performed_by: pending.performed_by,
                // A parked move from before the separate input existed
                // recorded one player for both roles.
                ownership_actor: pending.ownership_actor.resolve(pending.performed_by),
                with_entry_effect: pending.with_entry_effect,
                host_restriction: pending.host_restriction,
            },
            placement: pending.library_placement,
            library_shuffle: pending.library_shuffle,
            exile_links: ExileLinkSpec {
                duration: pending.exile_duration,
                controller: pending.exile_controller,
                tracking: pending.exile_tracking,
            },
            replacement_applied: pending.replacement_applied,
            face_down_in_exile: pending.face_down_in_exile,
        }
    }

    /// Effect- or ability-driven move with no destination modifiers.
    pub fn effect(object_id: ObjectId, to: Zone, source: ObjectId) -> Self {
        Self {
            object_id,
            to,
            cause: ZoneChangeCause::Effect { source },
            mods: EntryMods::default(),
            placement: None,
            library_shuffle: LibraryShuffleMode::PerObject,
            exile_links: ExileLinkSpec::default(),
            replacement_applied: HashSet::new(),
            face_down_in_exile: ExileConcealment::Public,
        }
    }

    /// Cost-payment move (delve exile, additional-cost discard/exile).
    pub fn cost(object_id: ObjectId, to: Zone, source: ObjectId) -> Self {
        Self {
            object_id,
            to,
            cause: ZoneChangeCause::Cost { source },
            mods: EntryMods::default(),
            placement: None,
            library_shuffle: LibraryShuffleMode::PerObject,
            exile_links: ExileLinkSpec::default(),
            replacement_applied: HashSet::new(),
            face_down_in_exile: ExileConcealment::Public,
        }
    }

    /// CR 701.9a + CR 514.1: a simultaneous discard from the owner's hand.
    pub(super) fn discard(object_id: ObjectId, source: Option<(ObjectId, PlayerId)>) -> Self {
        let (source, source_controller) = source.unzip();
        Self {
            cause: ZoneChangeCause::Discard {
                source,
                source_controller,
            },
            ..Self::state_based_action(object_id, Zone::Graveyard)
        }
    }

    /// CR 608.2n / CR 608.3e: post-resolution default move of the spell object
    /// itself (instant/sorcery → graveyard, fizzled/countered-on-resolution
    /// spell, prevented permanent spell → graveyard). The spell moves itself,
    /// so there is no external source — `move_object` anchors attribution on the
    /// object for the (inert, non-battlefield) entry bookkeeping.
    pub fn spell_resolution_default(object_id: ObjectId, to: Zone) -> Self {
        Self {
            object_id,
            to,
            cause: ZoneChangeCause::SpellResolutionDefault,
            mods: EntryMods::default(),
            placement: None,
            library_shuffle: LibraryShuffleMode::PerObject,
            exile_links: ExileLinkSpec::default(),
            replacement_applied: HashSet::new(),
            face_down_in_exile: ExileConcealment::Public,
        }
    }

    /// CR 704: state-based action zone change with no destination modifiers.
    pub fn state_based_action(object_id: ObjectId, to: Zone) -> Self {
        Self {
            object_id,
            to,
            cause: ZoneChangeCause::StateBasedAction,
            mods: EntryMods::default(),
            placement: None,
            library_shuffle: LibraryShuffleMode::PerObject,
            exile_links: ExileLinkSpec::default(),
            replacement_applied: HashSet::new(),
            face_down_in_exile: ExileConcealment::Public,
        }
    }

    /// CR 121.1 + CR 504.1: drawing a card moves the top card of the library
    /// into the owner's hand. Like [`Self::spell_resolution_default`], this is a
    /// sourceless move that STILL consults the pipeline (Draw is non-exempt) —
    /// the draw-step draw (CR 504.1) is a turn-based action with no causing
    /// object, and an effect-driven draw's `Moved` redirect is attributed to the
    /// REPLACEMENT's source, not the draw cause. `seed_applied` carries the
    /// outer `ReplacementEvent::Draw` pass's applied set so the inner `Moved`
    /// consult does not double-apply a def that already fired at draw level
    /// (CR 614.5, PLAN Risk #5). `drawer` is the player whose hand receives the
    /// card (CR 121.1).
    pub fn draw(
        object_id: ObjectId,
        drawer: PlayerId,
        seed_applied: HashSet<AppliedReplacementKey>,
    ) -> Self {
        Self {
            object_id,
            to: Zone::Hand,
            cause: ZoneChangeCause::Draw {
                seed_applied: seed_applied.clone(),
            },
            mods: EntryMods {
                performed_by: Some(drawer),
                ownership_actor: Some(drawer),
                ..EntryMods::default()
            },
            placement: None,
            library_shuffle: LibraryShuffleMode::PerObject,
            exile_links: ExileLinkSpec::default(),
            replacement_applied: seed_applied,
            face_down_in_exile: ExileConcealment::Public,
        }
    }

    /// CR 601.2a: casting moves the card from where it is to the stack — part
    /// of the casting process, exempt from the replacement consult. `caster` is
    /// the player who performs the move.
    pub fn casting_to_stack(object_id: ObjectId, source: ObjectId, caster: PlayerId) -> Self {
        Self {
            object_id,
            to: Zone::Stack,
            cause: ZoneChangeCause::CastingToStack { source },
            mods: EntryMods {
                performed_by: Some(caster),
                ownership_actor: Some(caster),
                ..EntryMods::default()
            },
            placement: None,
            library_shuffle: LibraryShuffleMode::PerObject,
            exile_links: ExileLinkSpec::default(),
            replacement_applied: HashSet::new(),
            face_down_in_exile: ExileConcealment::Public,
        }
    }

    /// CR 103.5: pregame procedure (opening-draw / mulligan shuffle, bottom-of-
    /// library returns, opening-hand actions) — exempt from the replacement
    /// consult. `placement` is honored so mulligan bottoming reuses the
    /// library-placement arm.
    pub fn pregame(object_id: ObjectId, to: Zone) -> Self {
        Self {
            object_id,
            to,
            cause: ZoneChangeCause::PregameProcedure,
            mods: EntryMods::default(),
            placement: None,
            library_shuffle: LibraryShuffleMode::PerObject,
            exile_links: ExileLinkSpec::default(),
            replacement_applied: HashSet::new(),
            face_down_in_exile: ExileConcealment::Public,
        }
    }

    /// CR 800.4a: a player left the game; objects they own leave the game (are
    /// exiled). "This is not a state-based action" — exempt from the consult.
    pub fn player_left_game(object_id: ObjectId, to: Zone) -> Self {
        Self {
            object_id,
            to,
            cause: ZoneChangeCause::PlayerLeftGame,
            mods: EntryMods::default(),
            placement: None,
            library_shuffle: LibraryShuffleMode::PerObject,
            exile_links: ExileLinkSpec::default(),
            replacement_applied: HashSet::new(),
            face_down_in_exile: ExileConcealment::Public,
        }
    }

    /// CR 730.3d + CR 903.9b-c: Route one absorbed component through the
    /// replacement pipeline. The delivery recognizes its split marker and
    /// preserves `ZoneChanged { from: None }`, so this is not an independent
    /// battlefield exit even though its would-move event is replaceable.
    pub(crate) fn merged_component(
        object_id: ObjectId,
        to: Zone,
        placement: Option<LibraryPosition>,
        library_shuffle: LibraryShuffleMode,
    ) -> Self {
        Self {
            object_id,
            to,
            cause: ZoneChangeCause::MergedComponentRouting,
            mods: EntryMods::default(),
            placement,
            library_shuffle,
            exile_links: ExileLinkSpec::default(),
            replacement_applied: HashSet::new(),
            face_down_in_exile: ExileConcealment::Public,
        }
    }

    /// Debug/admin tooling forcing a zone change — exempt from the consult.
    pub fn debug(object_id: ObjectId, to: Zone) -> Self {
        Self {
            object_id,
            to,
            cause: ZoneChangeCause::DebugCommand,
            mods: EntryMods::default(),
            placement: None,
            library_shuffle: LibraryShuffleMode::PerObject,
            exile_links: ExileLinkSpec::default(),
            replacement_applied: HashSet::new(),
            face_down_in_exile: ExileConcealment::Public,
        }
    }

    /// CR 614.1: enters tapped.
    pub fn tapped(mut self) -> Self {
        self.mods.enter_tapped = EtbTapState::Tapped;
        self
    }

    /// CR 712.14a: enters showing its back face.
    pub fn transformed(mut self) -> Self {
        self.mods.enter_transformed = true;
        self
    }

    /// CR 110.2a: enters under the given player's control.
    pub fn under_control_of(mut self, player: PlayerId) -> Self {
        self.mods.controller_override = Some(player);
        self
    }

    /// CR 122.1 + CR 614.1c: enters with the given counters.
    pub fn with_counters(mut self, counters: Vec<(CounterType, u32)>) -> Self {
        self.mods.enter_with_counters = counters;
        self
    }

    /// CR 303.4f: pre-resolved aura host.
    pub fn attached_to(mut self, target: AttachTarget) -> Self {
        self.mods.attach_to = Some(target);
        self
    }

    /// CR 708.2a + CR 708.3: enters the battlefield face down showing the given
    /// profile (morph / manifest vanilla 2/2). The delivery tail snapshots the
    /// real face into `back_face` and applies the profile before the entry, so
    /// callers no longer override characteristics manually after the move.
    pub fn face_down(mut self, profile: FaceDownProfile) -> Self {
        self.mods.face_down_profile = Some(profile);
        self
    }

    /// CR 608.2c: mark this entry as the producer a following demonstrative
    /// anaphor binds to. Opt-in, so an unmarked delivery never touches the
    /// game-lifetime referent slot.
    pub fn publishing_chain_referent(mut self) -> Self {
        self.mods.chain_referent = crate::types::zones::ChainReferentIntent::Publishes;
        self
    }

    /// Library placement override (`LibraryPosition::Top` / `Bottom` /
    /// `NthFromTop`). Only meaningful when `to == Zone::Library`.
    pub fn at_library_position(mut self, position: LibraryPosition) -> Self {
        self.placement = Some(position);
        self
    }

    /// CR 701.24a: mark this library delivery as the move component of a
    /// terminal-shuffle operation (see [`Self::library_shuffle`]).
    pub fn with_library_shuffle(mut self, library_shuffle: LibraryShuffleMode) -> Self {
        self.library_shuffle = library_shuffle;
        self
    }

    /// CR 406.3: Conceal this card immediately if the replacement-aware move
    /// delivers it to Exile.
    pub fn face_down_in_exile(mut self) -> Self {
        self.face_down_in_exile = ExileConcealment::FaceDown;
        self
    }

    /// CR 614.5: seed a child/modified move with the replacements already
    /// applied to its originating event.
    pub fn with_replacement_applied(mut self, applied: HashSet<AppliedReplacementKey>) -> Self {
        self.replacement_applied = applied;
        self
    }

    /// CR 608.2c: name the player performing this move, so a
    /// delivery that settles the object in exile records who exiled it, and,
    /// separately, the player `EntryOwnership::ActorOwns` reads for ownership.
    pub(crate) fn actors(mut self, actors: MoveActors) -> Self {
        self.mods.performed_by = actors.performed_by;
        self.mods.ownership_actor = actors.ownership_actor;
        self
    }

    /// CR 121.1 + CR 608.2c: name the player whose hand receives the card, only
    /// when the requested destination is Hand, so a requested Exile never gains a
    /// performer; a Hand request that a `Moved` replacement redirects to Exile
    /// keeps it.
    pub fn hand_taker(self, player: PlayerId) -> Self {
        if self.to == Zone::Hand {
            self.actors(MoveActors::performer_and_owner(player))
        } else {
            self
        }
    }

    /// Record an "exiled with this source" link (CR 614 exile-tracking class).
    pub fn track_exiled_by_source(mut self) -> Self {
        self.exile_links.tracking = ZoneDeliveryExileTracking::TrackBySource;
        self
    }

    /// Install a duration-bound exile link (e.g. `UntilHostLeavesPlay`).
    pub fn exile_for_duration(mut self, duration: Duration) -> Self {
        self.exile_links.duration = Some(duration);
        self
    }

    /// The source object this move is attributed to, if any. Exempt causes that
    /// carry no source return `None`.
    fn source(&self) -> Option<ObjectId> {
        // Exhaustive, no wildcard: a new `ZoneChangeCause` variant must make an
        // explicit source decision (mirrors `is_exempt`'s mandate above) rather
        // than silently inherit `None`.
        match &self.cause {
            ZoneChangeCause::Effect { source }
            | ZoneChangeCause::Cost { source }
            | ZoneChangeCause::CastingToStack { source } => Some(*source),
            // CR 504.1: a draw-step draw is a turn-based action with no causing
            // object; effect-driven draws attribute redirects to the replacement
            // source, not the move cause — so `Draw` is sourceless.
            ZoneChangeCause::Discard { source, .. } => *source,
            ZoneChangeCause::Draw { .. }
            | ZoneChangeCause::SpellResolutionDefault
            | ZoneChangeCause::StateBasedAction
            | ZoneChangeCause::CommanderRuleReturn
            | ZoneChangeCause::PregameProcedure
            | ZoneChangeCause::PlayerLeftGame
            | ZoneChangeCause::MergedComponentRouting
            | ZoneChangeCause::DebugCommand => None,
        }
    }
}

/// Proof that a `ZoneChange` event has cleared the replacement consult and is
/// safe to deliver. Mintable in exactly three places, all in this module:
/// (a) after `replace_event` returns `Execute(ZoneChange{..})` inside
/// `move_object`; (b) directly from an exempt-cause request; (c) the
/// `approve_post_replacement` path for outer-wrapper-lowered events.
///
/// MUST NOT derive `Serialize`, `Deserialize`, `Clone`, or `Default` — any of
/// these would mint a token outside the pipeline (deserialization, cloning a
/// stashed token, `Default::default()`) and silently reopen the loophole. A CI
/// grep for derives adjacent to this type backs the review rule.
pub struct ApprovedZoneChange {
    event: ProposedEvent,
    _seal: (),
}

impl ApprovedZoneChange {
    /// The third mint path (PLAN §6.2): seal an event that has already completed
    /// a full replacement pass OUTSIDE this module — the outer Destroy /
    /// Sacrifice / Discard pass lowers into a `ZoneChange` carrying its
    /// `applied: HashSet<AppliedReplacementKey>`. Legal ONLY on `ZoneChange` payloads;
    /// returns `Err(event)` for anything else so the caller can fall back.
    /// Re-proposing such an event through `move_object` would discard `applied`
    /// and double-apply Moved definitions / redo CR 616.1 ordering.
    pub(crate) fn approve_post_replacement(
        event: ProposedEvent,
    ) -> Result<ApprovedZoneChange, Box<ProposedEvent>> {
        if matches!(event, ProposedEvent::ZoneChange { .. }) {
            Ok(ApprovedZoneChange { event, _seal: () })
        } else {
            Err(Box::new(event))
        }
    }

    /// Mint internally once `move_object`'s ZoneChange arm has a post-replacement
    /// (or exempt) event ready to deliver.
    fn seal(event: ProposedEvent) -> ApprovedZoneChange {
        ApprovedZoneChange { event, _seal: () }
    }
}

/// Context threaded into `deliver`: the attributed source, exile-link spec,
/// and the continuation-drain owner. Consumed by the bucket-A
/// `deliver(approved, ctx)` migrations.
///
/// PLAN Open Question #3 (RESOLVED): play/cast provenance is NOT a ctx knob.
/// `played_from_zone` (land-play provenance, CR 305.1) is established by the
/// land-play action and cleared only on battlefield EXIT
/// (`reset_for_battlefield_exit`) — nothing clears it during a battlefield
/// ENTRY, so the former `ctx.played_from_zone` re-stamp preserved a value that
/// was never destroyed (verified against `reset_for_battlefield_entry` and the
/// field's writer set; the capture/restore was a defensive no-op since PR
/// #1119 introduced it). The cast-link family that IS cleared on entry
/// (CR 400.7d: kicker / Gift recipient / additional-cost / convoke / cast-timing
/// memory) is preserved structurally by the delivery itself — see
/// [`CastLinkSnapshot`].
pub(crate) struct DeliveryCtx {
    pub source_id: Option<ObjectId>,
    pub exile_links: ExileLinkSpec,
    /// CR 614.12a: who drains `post_replacement_continuation` after this
    /// delivery (see [`PostReplacementDrainOwner`]).
    pub drain: PostReplacementDrainOwner,
}

/// CR 400.7d + CR 608.3: the cast-link family — information about the spell
/// that became the permanent, which an ability of that permanent may
/// reference ("if it was kicked", convoke history, cast-timing permission).
/// `reset_for_battlefield_entry` (CR 400.7) clears these on entry; the
/// delivery snapshots them from the pre-move STACK object and restores them
/// right after the move, for `Stack → Battlefield` deliveries only.
/// Establishment is exclusive to the cast pathway (`finalize_cast_to_stack`),
/// so the gate makes effect-driven puts (Reanimate class) structurally unable
/// to resurrect stale cast provenance.
struct CastLinkSnapshot {
    cast_from_zone: Option<Zone>,
    cast_controller: Option<PlayerId>,
    cast_timing_permission: Option<CastTimingPermission>,
    kickers_paid: Vec<KickerVariant>,
    /// CR 702.174a: Opponent promised the Gift when this spell was cast.
    gift_recipient: Option<PlayerId>,
    additional_cost_payment_count: u32,
    additional_cost_payments: Vec<AdditionalCostInstancePayment>,
    convoked_creatures: Vec<ObjectId>,
    // CR 400.7d: the object paid as a cost to cast the spell (e.g. the
    // emerge-sacrificed creature) is part of the cast-link family cleared on
    // entry; snapshot and restore it like the other members.
    cast_cost_paid_object: Option<CostPaidObjectSnapshot>,
}

/// Result of a single zone-move attempt through the replacement pipeline.
pub(crate) enum ZoneMoveResult {
    /// Object was moved (or prevented). Continue processing.
    Done,
    /// A replacement effect needs a player choice before continuing.
    NeedsChoice(PlayerId),
    /// An Aura entered via a non-spell effect and needs an enchant-host choice.
    NeedsAuraAttachmentChoice,
}

/// Exact completion information used by logical zone-change owners. The public
/// result surface deliberately remains the established three-way enum; callers
/// that do not own a logical group do not need terminal provenance.
pub(crate) enum ZoneMoveTerminalResult {
    Completed(ZoneMoveCompletion),
    NeedsChoice(PlayerId),
    NeedsAuraAttachmentChoice,
}

impl ZoneMoveTerminalResult {
    pub(crate) fn into_zone_move_result(self) -> ZoneMoveResult {
        match self {
            Self::Completed(_) => ZoneMoveResult::Done,
            Self::NeedsChoice(player) => ZoneMoveResult::NeedsChoice(player),
            Self::NeedsAuraAttachmentChoice => ZoneMoveResult::NeedsAuraAttachmentChoice,
        }
    }
}

/// Derive the only valid completed-delivery classification from an explicit
/// slice and the pre-delivery incarnation. A redirect is still `Moved`; an
/// accepted delivery with no exact `ZoneChanged` record is `Remained`.
pub(crate) fn zone_move_completion_from_delivery(
    member: ObjectIncarnationRef,
    delivery_events: &[GameEvent],
) -> ZoneMoveCompletion {
    PendingZoneChangeDelivery::completion_from_delivery_events(member, delivery_events)
}

pub(crate) enum ZoneDeliveryResult {
    Done,
    NeedsChoice(PlayerId),
}

/// CR 508.4: who seats an entrant put onto the battlefield attacking once its
/// entry has completed, when its delivery pauses before that. The value is fixed
/// before the delivery, by the move's caller, and names the authority that will
/// read the owed seat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PausedEntryAttackSeat {
    /// A `PendingChangeZoneIteration` or `PendingBatchDeliveries` resumes the
    /// paused member and takes its stamp.
    ResumingOwner,
    /// No logical owner resumes the move. The move's child stack begins at
    /// `child_stack_start`, and when the entry pauses, a seat frame is parked
    /// there.
    SeatFrame {
        child_stack_start: crate::types::resolution::ChildStackDepth,
    },
    /// The delivery's own seat runs before its continuation
    /// (`PostReplacementDrainOwner::CallerEpilogue`), or the caller never puts an
    /// attacking entrant. Nothing is owed after a pause.
    DeliverySeat,
}

impl PausedEntryAttackSeat {
    /// No logical owner resumes this move. The boundary is captured before the
    /// move's operation pushes its first frame, so a seat frame parked there lies
    /// beneath that operation's whole child stack, a Devour snapshot included.
    pub(crate) fn seat_frame(state: &GameState) -> Self {
        Self::SeatFrame {
            child_stack_start: state.resolution_stack.capture_child_boundary(),
        }
    }

    /// CR 508.4: is an attacking battlefield entrant's seat owed, after a pause,
    /// to an authority that resumes after its entry?
    fn owed(self, enters_attacking: bool) -> crate::game::engine_replacement::OwedEntrySeat {
        match self {
            Self::ResumingOwner | Self::SeatFrame { .. } if enters_attacking => OwedEntrySeat::Owed,
            Self::ResumingOwner | Self::SeatFrame { .. } | Self::DeliverySeat => {
                OwedEntrySeat::NotOwed
            }
        }
    }

    /// CR 508.4: an owed seat was stamped on `object_id`'s parked entry; with no
    /// logical owner to take it, park the seat frame at the move's boundary.
    fn park_seat_frame_for_stamp(self, state: &mut GameState, object_id: ObjectId) {
        match self {
            Self::SeatFrame { child_stack_start } => {
                if let Some(entrant) = state
                    .objects
                    .get(&object_id)
                    .map(ObjectIncarnationRef::from_object)
                {
                    state.park_entry_attack_seat_after_child(entrant, child_stack_start);
                }
            }
            Self::ResumingOwner | Self::DeliverySeat => {}
        }
    }
}

/// THE single zone-change entry point. Reads `from` from the object's current
/// zone, unpacks `EntryMods` / `ExileLinkSpec`, and runs the proposal through
/// the replacement pipeline + delivery tail.
///
/// `pub(crate)` while `ZoneMoveResult` is `pub(crate)`: every caller lives in the
/// engine crate. (PLAN §1.3 writes `pub fn`; widening to `pub` only matters once
/// a cross-crate consumer exists, which it does not yet.)
pub(crate) fn move_object(
    state: &mut GameState,
    req: ZoneMoveRequest,
    events: &mut Vec<GameEvent>,
) -> ZoneMoveResult {
    move_object_with_terminal(state, req, &[], events).into_zone_move_result()
}

#[cfg(feature = "test-support")]
pub fn move_object_for_test(
    state: &mut GameState,
    req: ZoneMoveRequest,
    events: &mut Vec<GameEvent>,
) -> bool {
    matches!(
        move_object(state, req, events),
        ZoneMoveResult::NeedsChoice(_)
    )
}

/// Whether `zones::move_to_zone` will reject moving `object` to `to` as one of
/// its two object-level no-ops (below); its other rejections — CR 304.4 /
/// CR 307.4 instants and sorceries, CR 712.14a a card with no back face put
/// onto the battlefield transformed, CR 614.17 "can't enter" statics — are
/// decided at delivery. Its callers (below) run it before they build a
/// proposal, so no replacement is consulted, consumed (`last_effect_count`,
/// CR 616.1 choices) or prompted for a move that never happens.
/// CR 111.8: a token that has left the battlefield can't move to another zone
/// or come back onto the battlefield; it remains in its current zone and ceases
/// to exist at the next SBA check (CR 704.5d). An exact CR 601.2a pending spell
/// plus its announcement placeholder makes the retained-origin representation
/// stack-resident until its delivery.
/// CR 400.6 + CR 603.6d + CR 614.12: a Battlefield -> Battlefield move is not a
/// zone change, so no event puts the permanent onto the battlefield for an
/// "enters with" / "as enters" replacement — including the CR 306.5b /
/// CR 310.4b intrinsic counters — to modify. CR 603.2g + CR 603.6a: and no
/// enters-the-battlefield trigger event occurs.
/// Callers: `move_object_with_terminal` (THE zone-change entry point),
/// `execute_zone_move_with_applied_terminal` (the effect-driven funnel every
/// `execute_zone_move*` wrapper reaches) and
/// `engine_debug::enter_battlefield_with_etb` (the sandbox consulting entry).
pub(crate) fn zone_move_is_primitive_noop(
    state: &GameState,
    object: &GameObject,
    to: Zone,
) -> bool {
    // CR 111.8: a token outside the battlefield (and not stack-resident) stays
    // put — except a Horde-deck token, which moves by design in boss-deck
    // games (see `zones::token_cannot_change_zones`).
    zones::token_cannot_change_zones(state, object)
        // CR 400.6 + CR 603.6d: Battlefield -> Battlefield is no entry event.
        || (object.zone == Zone::Battlefield && to == Zone::Battlefield)
}

/// CR 800.4b: an object that would enter under a departed player's control
/// remains in its current zone. This is independent of the effect's controller,
/// the card's owner, and the player performing its move.
fn entry_controller_has_left(
    state: &GameState,
    object: &GameObject,
    to: Zone,
    controller_override: Option<PlayerId>,
) -> bool {
    to == Zone::Battlefield
        && !crate::game::players::is_alive(state, controller_override.unwrap_or(object.controller))
}

/// CR 800.4b + CR 616.1: finish only the active logical owner's exact parked
/// entry when its latched chooser and intended entry controller have left.
/// Both legacy iterations and staged populations retain the `Remained` result
/// for their ordinary resume driver. Its hypothetical transformed-entry
/// projection ends here; a replacement-cost payer is not ours to retire.
pub(crate) fn terminalize_paused_entry_for_departed_controller(
    state: &mut GameState,
    departed: PlayerId,
) -> bool {
    if state.waiting_for.acting_player() != Some(departed) || state.replacement_may_cost_paused {
        return false;
    }
    let paused = state
        .active_change_zone_frame()
        .and_then(|frame| frame.pending.as_ref())
        .and_then(|pending| pending.paused_current.as_ref())
        .or_else(|| {
            state
                .active_batch_delivery()
                .and_then(|owner| owner.paused_current.as_ref())
        });
    let Some(paused) = paused else {
        return false;
    };
    if paused.terminal_completion.is_some() {
        return false;
    }
    let Some(replacement) = state.pending_replacement.as_ref() else {
        return false;
    };
    if !replacement.parks_delivery(&paused.expected_event) {
        return false;
    }
    let ProposedEvent::ZoneChange {
        object_id,
        to,
        controller_override,
        ..
    } = &replacement.proposed
    else {
        return false;
    };
    let Some(object) = state.objects.get(object_id) else {
        return false;
    };
    if ObjectIncarnationRef::from_object(object) != paused.member
        || controller_override.unwrap_or(object.controller) != departed
        || !entry_controller_has_left(state, object, *to, *controller_override)
    {
        return false;
    }
    let member = paused.member;
    let expected_event = paused.expected_event.clone();
    // No ZoneChanged occurrence is manufactured: the entry did not happen.
    // The shared capture boundary, not field removal, terminalizes the member.
    assert!(state.capture_paused_zone_change_delivery(
        member,
        &expected_event,
        &[],
        ZoneMoveCompletion::Remained,
    ));
    state
        .pending_replacement
        .take()
        .expect("the terminalized delivery owns its parked replacement");
    if matches!(
        state
            .liminal_entries
            .get(&member.object_id)
            .map(|entry| &entry.kind),
        Some(LiminalEntryKind::TransformedEntry)
    ) {
        state.liminal_entries.remove(&member.object_id);
    }
    true
}

pub(crate) fn move_object_with_terminal(
    state: &mut GameState,
    req: ZoneMoveRequest,
    // CR 614.4 + CR 614.12: the announced members of the entry event this move belongs to
    // (`LogicalZoneChangeGroup::announced_members`); `&[]` for a lone move.
    event_members: &[ObjectIncarnationRef],
    events: &mut Vec<GameEvent>,
) -> ZoneMoveTerminalResult {
    let attack_seat = PausedEntryAttackSeat::seat_frame(state);
    move_object_with_attack_seat(state, req, attack_seat, event_members, events)
}

pub(crate) fn move_object_with_attack_seat(
    state: &mut GameState,
    req: ZoneMoveRequest,
    attack_seat: PausedEntryAttackSeat,
    event_members: &[ObjectIncarnationRef],
    events: &mut Vec<GameEvent>,
) -> ZoneMoveTerminalResult {
    move_batch_member_with_terminal(state, req, attack_seat, None, event_members, events)
}

/// CR 730.3 + CR 603.10a: the logical owner that announced one member's move —
/// a `BatchDelivery` or a `ChangeZone` iteration, named by its group. A merged
/// permanent's component batch links to this owner, which alone collects and
/// records that departure.
pub(crate) struct MemberDeliveryOwner {
    pub group: LogicalZoneChangeGroupId,
    pub member: ObjectIncarnationRef,
    pub expected_event: Option<ProposedEvent>,
    /// Retained authority installed after the Aura-host consult.
    pub population_devour_snapshot: Option<HashSet<ObjectId>>,
    /// Retained authority installed after the Aura-host consult.
    pub approved_post_replacement: Option<crate::types::game_state::PostReplacementDrainStack>,
    pub inherited_arrangements: Vec<StagedLibraryArrangement>,
}

fn move_batch_member_with_terminal(
    state: &mut GameState,
    req: ZoneMoveRequest,
    attack_seat: PausedEntryAttackSeat,
    owner: Option<MemberDeliveryOwner>,
    // CR 614.4 + CR 614.12: the announced members of the entry event this move belongs to.
    event_members: &[ObjectIncarnationRef],
    events: &mut Vec<GameEvent>,
) -> ZoneMoveTerminalResult {
    let Some(object) = state.objects.get(&req.object_id) else {
        // The object no longer exists (already moved / ceased to exist); nothing
        // to do. The unconditional guards in `zones.rs` would no-op anyway.
        return ZoneMoveTerminalResult::Completed(ZoneMoveCompletion::Remained);
    };
    let from_zone = object.zone;
    let member = ObjectIncarnationRef::from_object(object);

    // CR 111.8 + CR 603.2g (PLAN §8 Risk #11): Hoist the cheap object-level guards that
    // `zones::move_to_zone` enforces unconditionally to BEFORE the replacement
    // consult. The pipeline now runs `replace_event` ahead of the primitive's
    // delivery-time guards, so a replacement could otherwise be "consumed"
    // (`last_effect_count`, CR 616.1 choices) on a move the primitive then
    // rejects as a no-op. These two are pure object-level reads with no game
    // effect, so testing them up front cannot change observable behavior — it
    // only avoids spending a one-shot replacement on a move that never happens.
    if zone_move_is_primitive_noop(state, object, req.to) {
        return ZoneMoveTerminalResult::Completed(ZoneMoveCompletion::Remained);
    }
    if entry_controller_has_left(state, object, req.to, req.mods.controller_override) {
        return ZoneMoveTerminalResult::Completed(ZoneMoveCompletion::Remained);
    }

    // Library-placement arm (W3). A `Some(placement)` request lands the object at
    // a specific library index instead of shuffling it in: a placement instruction
    // is not a shuffle instruction (CR 701.24a defines shuffling as randomizing the
    // library so no player knows its order). The tail's auto-shuffle convention
    // applies only to placement-less library deliveries. (CR 701.24g governs the
    // different case where an effect instructs BOTH a shuffle and a placement
    // simultaneously — the shuffle then happens with the object pinned at the
    // requested position; that case is not this gate.)
    //
    // For EXEMPT causes (pregame opening-hand bottoming, debug top/Nth) the
    // consult is skipped — exactly as the raw `move_to_library_at_index` callers
    // did before migration — and the object is placed directly. The unconditional
    // CR 111.8 token / CR 400.7 cleanup guards live inside the primitive itself.
    //
    // For NON-EXEMPT causes the consult RUNS (W3 completion): a board-wide `Moved`
    // "would be put into a library → ... instead" redirect (none exist in the
    // current pool — behavior-preserving today; re-verify with
    //   rg -o 'destination_zone\(Zone::\w+\)' crates/engine/src | sort | uniq -c
    // ) is honored. The delivered destination decides placement: if the redirect
    // sent the object elsewhere, `deliver_replaced_zone_change` ignores the
    // placement; if it still lands in the library, the object is placed at the
    // requested index and the tail's auto-shuffle is suppressed (CR 701.24a: a
    // placement is not a shuffle).
    //
    // Phase E tranche 2: six production raw library-position callers still bypass
    // this consult by calling `zones::move_to_library_position` /
    // `move_to_library_at_index` directly instead of routing through
    // `move_object`'s placement arm. They are:
    //   - engine_resolution_choices.rs: clash return (~2989)
    //   - engine_resolution_choices.rs: EffectZoneChoice bottom placement (~7260)
    //   - engine_resolution_choices.rs: EffectZoneChoice top/Nth placement (~7272)
    //   - engine_resolution_choices.rs: EffectZoneChoice mixed-source reorder (~7333)
    //   - zone_pipeline.rs: exempt library-placement delivery (~821)
    //   - zone_pipeline.rs: replacement delivery placement (~2353)
    // Migrating each onto this arm is a production no-op today (the only
    // `Moved` definition targeting the library is test-only) but pins the
    // redirect consult for the future. Re-verify the census before lifting:
    //   rg -o 'destination_zone\(Zone::\w+\)' crates/engine/src | sort | uniq -c
    if let Some(position) = req.placement.clone() {
        if req.to == Zone::Library {
            // CR 701.20b + CR 701.20d: A card already in the library placed at a
            // library position is an in-library reorder, not a zone change. Route it
            // directly to the library reorder authority without constructing a zone-change
            // proposal or consulting replacements.
            if from_zone == Zone::Library || req.cause.is_exempt() {
                let index = match position {
                    LibraryPosition::Top => Some(0),
                    LibraryPosition::Bottom => None,
                    // CR: `NthFromTop { n }` is 1-based ("second from the top" =>
                    // n=2, index 1); `move_to_library_at_index` is 0-based.
                    LibraryPosition::NthFromTop { n } => Some(n.saturating_sub(1) as usize),
                    // CR 401.7: "beneath the top N cards" is only produced by the
                    // `PutAtLibraryPosition` resolver, which moves directly and never
                    // routes through this rebuilt-tail path. Handled for exhaustiveness:
                    // a literal depth is honored (0-based index), a runtime-resolved
                    // depth cannot be evaluated without the originating ability here.
                    LibraryPosition::BeneathTop { depth } => match depth {
                        crate::types::ability::QuantityExpr::Fixed { value } => {
                            Some(value.max(0) as usize)
                        }
                        _ => None,
                    },
                    // Digital-only Alchemy: `RandomWithinTop` only flows from the
                    // Conjure resolver (`conjure.rs`), which places the card
                    // directly and never routes through this rebuilt-tail path.
                    // Exhaustiveness arm: default placement.
                    LibraryPosition::RandomWithinTop { .. } => None,
                };
                let delivery_start = events.len();
                zones::move_to_library_at_index(state, req.object_id, index, events);
                return ZoneMoveTerminalResult::Completed(zone_move_completion_from_delivery(
                    member,
                    &events[delivery_start..],
                ));
            }
            let source_id = req.source();
            let mut proposed =
                ProposedEvent::zone_change(req.object_id, from_zone, Zone::Library, source_id);
            if let ProposedEvent::ZoneChange {
                applied,
                face_down_in_exile: conceal_in_exile,
                library_placement,
                chain_referent,
                performed_by,
                ownership_actor,
                library_shuffle,
                ..
            } = &mut proposed
            {
                *library_placement = Some(Box::new(position.clone()));
                *chain_referent = req.mods.chain_referent;
                *performed_by = req.mods.performed_by;
                *ownership_actor = req.mods.ownership_actor.into();
                *applied = req.replacement_applied.clone();
                *conceal_in_exile = req.face_down_in_exile;
                *library_shuffle = req.library_shuffle;
            }
            return match replacement::replace_event(state, proposed, events) {
                ReplacementResult::Execute(event) => {
                    let delivery_start = events.len();
                    match deliver_replaced_batch_member(
                        state,
                        event,
                        source_id,
                        req.exile_links.duration.as_ref(),
                        req.exile_links.controller,
                        matches!(
                            req.exile_links.tracking,
                            ZoneDeliveryExileTracking::TrackBySource
                        ),
                        PostReplacementDrainOwner::DeliveryTail,
                        attack_seat,
                        None,
                        owner,
                        DeliveryAttachView::Unchecked,
                        events,
                    ) {
                        ZoneDeliveryResult::Done => ZoneMoveTerminalResult::Completed(
                            zone_move_completion_from_delivery(member, &events[delivery_start..]),
                        ),
                        ZoneDeliveryResult::NeedsChoice(player) => {
                            ZoneMoveTerminalResult::NeedsChoice(player)
                        }
                    }
                }
                ReplacementResult::Prevented => {
                    ZoneMoveTerminalResult::Completed(ZoneMoveCompletion::Prevented)
                }
                ReplacementResult::NeedsChoice(player) => {
                    // CR 616.1: park at the single unparked origin (mirrors
                    // `execute_zone_move`'s NeedsChoice arm) so the prompt surfaces.
                    state.waiting_for = replacement::replacement_choice_waiting_for(player, state);
                    ZoneMoveTerminalResult::NeedsChoice(player)
                }
            };
        }
    }

    let source_id = req.source();
    let exile_links = req.exile_links;
    let track_exiled_by_source = matches!(
        exile_links.tracking,
        ZoneDeliveryExileTracking::TrackBySource
    );

    // CR 121.1 + CR 614.5 (PLAN Risk #5): a draw (Library → Hand) consults the
    // pipeline so a `Moved` def scoped to a Hand-destination move can redirect
    // the drawn card. Drawing never enters the battlefield, so it has none of
    // `execute_zone_move`'s battlefield-entry machinery (ETB counters, aura
    // host, cast-link snapshot, devour) — run the bare consult + delivery here,
    // seeding the proposed event's `applied` set from the OUTER
    // `ReplacementEvent::Draw` pass (the `Draw` variant's `seed_applied`). The
    // dedup guard: a def already in `applied` is skipped at
    // `find_applicable_replacements`' `already_applied(&rid)` gate, so it cannot
    // fire at both the Draw level and this Moved level. The seed lives on the
    // `Draw` cause variant — no other cause produces one.
    if let ZoneChangeCause::Draw { seed_applied } = req.cause {
        let mut proposed = ProposedEvent::zone_change(req.object_id, from_zone, req.to, source_id);
        if let ProposedEvent::ZoneChange {
            applied,
            face_down_in_exile: conceal_in_exile,
            chain_referent,
            performed_by,
            ownership_actor,
            library_shuffle,
            ..
        } = &mut proposed
        {
            *chain_referent = req.mods.chain_referent;
            *performed_by = req.mods.performed_by;
            *ownership_actor = req.mods.ownership_actor.into();
            *applied = req.replacement_applied;
            applied.extend(seed_applied);
            *conceal_in_exile = req.face_down_in_exile;
            *library_shuffle = req.library_shuffle;
        }
        return match replacement::replace_event(state, proposed, events) {
            ReplacementResult::Execute(event) => {
                let delivery_start = events.len();
                match deliver_replaced_batch_member(
                    state,
                    event,
                    source_id,
                    exile_links.duration.as_ref(),
                    exile_links.controller,
                    track_exiled_by_source,
                    PostReplacementDrainOwner::DeliveryTail,
                    attack_seat,
                    None,
                    owner,
                    DeliveryAttachView::Unchecked,
                    events,
                ) {
                    ZoneDeliveryResult::Done => ZoneMoveTerminalResult::Completed(
                        zone_move_completion_from_delivery(member, &events[delivery_start..]),
                    ),
                    ZoneDeliveryResult::NeedsChoice(player) => {
                        ZoneMoveTerminalResult::NeedsChoice(player)
                    }
                }
            }
            ReplacementResult::Prevented => {
                ZoneMoveTerminalResult::Completed(ZoneMoveCompletion::Prevented)
            }
            ReplacementResult::NeedsChoice(player) => {
                // CR 616.1: park the surfaced ordering prompt (mirrors the
                // placement / `execute_zone_move` NeedsChoice arms). No
                // production `Moved` def targets a Hand destination today (audit:
                // every destination-unconstrained `Moved` def is `valid_card:
                // SelfRef`-bound to a battlefield host, and the only
                // `valid_card: None` class is destination-gated to Graveyard), so
                // this is unreachable for the current pool — parked for
                // correctness if a future to-Hand redirect surfaces a choice.
                state.waiting_for = replacement::replacement_choice_waiting_for(player, state);
                ZoneMoveTerminalResult::NeedsChoice(player)
            }
        };
    }

    // PLAN §3: exempt causes skip the `replace_event` consult and go straight to
    // delivery. The proposed event is sealed directly (no matcher pass) and runs
    // the same delivery tail as a post-replacement event, so the unconditional
    // primitive guards (CR 111.8 / 614.1d / 400.7) still apply. Exempt callers
    // carry default `EntryMods` today; seed any they DO carry so the contract is
    // uniform with the consulting path. The CR 614.1c replacement consult —
    // including the intrinsic enters-with seeding on the proposal — is not
    // applied; the non-debug exempt causes never reach the battlefield, and
    // `DebugCommand` installs only the CR 306.5b / CR 310.4b characteristic
    // counters below.
    if req.cause.is_exempt() {
        // DebugCommand skips the replacement consult and the delivery tail:
        // operator intent is "force the state" for scenario setup, so the
        // delivery tail's battlefield arms must not fire either — CR 614.1c
        // "enters with an additional counter" statics (Kalain class) must not
        // mint counters onto a debug-staged creature, `pending_etb_counters`
        // from delayed triggers must not be consumed, and the CR 614.12a
        // devour snapshot must not be captured. A battlefield arrival still
        // receives its CR 306.5b / CR 310.4b loyalty / defense counters
        // (`install_intrinsic_characteristic_counters`): CR 306.5c / CR 310.4c
        // make them the permanent's loyalty / defense, so omitting them leaves
        // a planeswalker whose loyalty field contradicts its counters. Route
        // through the no-tail primitive, which keeps every unconditional guard
        // (CR 111.8 token, CR 614.1d ETB block, CR 400.7 cleanup, ZoneChanged
        // emission) because those live in `zones::move_to_zone` itself. This
        // also makes DebugCommand non-pausing by construction: no
        // `apply_etb_counters` call means no counter-replacement pause can
        // park a prompt mid-debug-action, so debug callers may discard the
        // (always-`Done`) result. The other exempt causes keep the tail: it is
        // inert for their destinations (pregame exile/hand have no tail arms,
        // pregame library goes through the placement arm, elimination's
        // battlefield departure wants the `mark_layers_full`).
        if matches!(req.cause, ZoneChangeCause::DebugCommand) {
            let delivery_start = events.len();
            zones::move_to_zone(state, req.object_id, req.to, events);
            if req.face_down_in_exile.is_face_down() && req.to == Zone::Exile {
                zones::mark_face_down_in_exile(state, &mut events[delivery_start..], req.object_id);
            }
            // pod-lab loop-3 Q5: debug-staged board setup (GameScenario, the
            // shared seam nearly every engine integration test builds boards
            // through) stays maximally conservative and out of scope for the
            // move_to_zone incremental-flush carve-out below — there is zero
            // gameplay perf benefit to incrementalizing test/debug setup, and
            // the blast radius of a subtle divergence here is the whole test
            // suite. Unconditional, regardless of what move_to_zone's own
            // (now axis-gated) internal decision would otherwise have been.
            let completion = zone_move_completion_from_delivery(member, &events[delivery_start..]);
            // CR 306.5b + CR 306.5c / CR 310.4b + CR 310.4c: a planeswalker or
            // battle that actually arrived on the battlefield gets its printed
            // loyalty / defense counters. An arrival `move_to_zone` refuses (a
            // CR 614.17d "can't enter the battlefield" static, or a CR 304.4 /
            // CR 307.4 instant or sorcery) is not `Moved` and gets nothing; the
            // CR 111.8 and same-zone no-ops already returned above. The completion
            // is computed first, so the added `CounterAdded` events cannot change it.
            if req.to == Zone::Battlefield && completion == ZoneMoveCompletion::Moved {
                install_intrinsic_characteristic_counters(state, req.object_id, events);
            }
            crate::game::layers::mark_layers_full(state);
            return ZoneMoveTerminalResult::Completed(completion);
        }
        if matches!(req.cause, ZoneChangeCause::PlayerLeftGame)
            && !object.merged_components.is_empty()
        {
            // CR 800.4a: the procedure, not a replacement-aware delivery
            // batch, owns its still-merged permanent and every split card.
            let delivery_start = events.len();
            zones::move_to_zone(state, req.object_id, req.to, events);
            return ZoneMoveTerminalResult::Completed(zone_move_completion_from_delivery(
                member,
                &events[delivery_start..],
            ));
        }
        let mut proposed = ProposedEvent::zone_change(req.object_id, from_zone, req.to, source_id);
        if let ProposedEvent::ZoneChange {
            enter_transformed,
            enter_tapped,
            enters_attacking,
            controller_override,
            enter_with_counters,
            face_down_profile,
            face_down_in_exile: conceal_in_exile,
            chain_referent,
            performed_by,
            ownership_actor,
            library_shuffle,
            applied,
            ..
        } = &mut proposed
        {
            *library_shuffle = req.library_shuffle;
            *performed_by = req.mods.performed_by;
            *ownership_actor = req.mods.ownership_actor.into();
            *enter_transformed = req.mods.enter_transformed;
            if !req.mods.enter_tapped.is_unspecified() {
                *enter_tapped = req.mods.enter_tapped;
            }
            *enters_attacking = req.mods.enters_attacking;
            *controller_override = req.mods.controller_override;
            enter_with_counters.extend(req.mods.enter_with_counters.iter().cloned());
            *face_down_profile = req.mods.face_down_profile.clone().map(Box::new);
            *conceal_in_exile = req.face_down_in_exile;
            *chain_referent = req.mods.chain_referent;
            *applied = req.replacement_applied;
        }
        let approved = ApprovedZoneChange::seal(proposed);
        let delivery_start = events.len();
        return match deliver_batch_member(
            state,
            approved,
            DeliveryCtx {
                source_id,
                exile_links,
                drain: PostReplacementDrainOwner::DeliveryTail,
            },
            owner,
            events,
        ) {
            ZoneDeliveryResult::Done => ZoneMoveTerminalResult::Completed(
                zone_move_completion_from_delivery(member, &events[delivery_start..]),
            ),
            ZoneDeliveryResult::NeedsChoice(player) => ZoneMoveTerminalResult::NeedsChoice(player),
        };
    }

    execute_zone_move_with_applied_terminal(
        state,
        req.object_id,
        from_zone,
        req.to,
        // `execute_zone_move` requires a concrete source id. Exempt causes that
        // carry none use the object itself as the attribution anchor, matching
        // the pre-pipeline raw-move behavior (no source recorded for ETB).
        source_id.unwrap_or(req.object_id),
        exile_links.duration.as_ref(),
        req.mods.enter_transformed,
        req.mods.enter_tapped,
        req.mods.enters_attacking,
        attack_seat,
        req.mods.controller_override,
        &req.mods.enter_with_counters,
        req.mods.face_down_profile.as_ref(),
        req.face_down_in_exile,
        // CR 611.2e + CR 614.12: a staged ChangeZone population's requests carry the
        // resolution's with-entry effect; every other request-route producer carries none.
        req.mods.with_entry_effect.as_deref(),
        // CR 303.4f: a restricted ChangeZone population's requests carry the
        // instruction's host restriction to the host choice; others carry none.
        req.mods.host_restriction.as_deref(),
        event_members,
        req.mods.chain_referent,
        track_exiled_by_source,
        None,
        req.library_shuffle,
        None,
        exile_links.controller,
        MoveActors {
            performed_by: req.mods.performed_by,
            ownership_actor: req.mods.ownership_actor,
        },
        req.replacement_applied,
        owner,
        events,
    )
}

/// CR 303.4g + CR 614.12a + CR 707.5: un-deliver a copied Aura's battlefield
/// entry when it has no legal host. The object already moved and realized its
/// copy (that is the pause this seam answers), so denying the entry is the
/// inverse of a battlefield exit minus publication: the departure bundle
/// (`zones::apply_zone_exit_cleanup` — CR 122.2 counters cease, CR 613.1
/// layered characteristics revert to the printed card, combat/pairing pruned),
/// the CR 603.6c trigger-index prune a real exit performs, the entry ledger
/// rows tombstoned so no look-back testifies to an entry that never happened,
/// and a layer flush so no remaining object keeps a characteristic the phantom
/// permanent's statics gave it. The CR 303.4g disposition itself comes from
/// [`unhosted_aura_entry`], the same authority the pre-delivery consult uses:
/// a token isn't created, a stack-origin Aura goes to its owner's graveyard,
/// every other Aura remains in its current zone with its pre-move incarnation.
pub(crate) fn revert_copied_aura_entry(
    state: &mut GameState,
    object_id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> bool {
    // Find the paused delivery for this member to get the pre-move incarnation
    // and origin zone.
    let (origin_zone, pre_move_incarnation, member) = if let Some(paused) = state
        .active_change_zone_frame_mut()
        .and_then(|frame| frame.pending.as_mut())
        .and_then(|owner| owner.paused_current.as_mut())
        .filter(|paused| paused.member.object_id == object_id)
    {
        let ProposedEvent::ZoneChange { from, .. } = &paused.expected_event else {
            return false;
        };
        (*from, paused.member.incarnation, paused.member)
    } else if let Some(paused) = state
        .resolution_stack
        .active_batch_delivery_or_post_replacement_child_mut()
        .and_then(|owner| owner.paused_current.as_mut())
        .filter(|paused| paused.member.object_id == object_id)
    {
        let ProposedEvent::ZoneChange { from, .. } = &paused.expected_event else {
            return false;
        };
        (*from, paused.member.incarnation, paused.member)
    } else {
        // No paused delivery found - cannot revert properly.
        return false;
    };

    // Get the owner before mutably borrowing the object.
    let owner = state.objects.get(&object_id).map(|obj| obj.controller);
    let Some(owner) = owner else {
        return false;
    };
    let phantom_incarnation = state.objects[&object_id].incarnation;
    // CR 303.4g: the disposition is the pre-delivery authority's, keyed on the
    // entrant's token-ness and origin zone.
    let disposition = unhosted_aura_entry(&state.objects[&object_id], origin_zone);
    let destination = match disposition {
        UnhostedAuraEntry::NotCreated => None,
        UnhostedAuraEntry::RemainInCurrentZone => Some(origin_zone),
        UnhostedAuraEntry::OwnersGraveyard => Some(Zone::Graveyard),
    };

    // CR 400.7 + CR 613.1: the departure bundle every battlefield exit runs
    // (counters cease per CR 122.2, layered characteristics — including the
    // realized copy — revert to the printed card, combat and pairing pruned),
    // before the zone lists are rewritten below.
    crate::game::zones::apply_zone_exit_cleanup(
        state,
        object_id,
        Zone::Battlefield,
        destination.unwrap_or(origin_zone),
        Vec::new(),
    );

    match destination {
        None => {
            // CR 303.4g: token Auras are not created.
            state.battlefield.retain(|&id| id != object_id);
            state.objects.remove(&object_id);
        }
        Some(destination) => {
            // Remove from battlefield zone list.
            crate::game::zones::remove_from_zone(state, object_id, Zone::Battlefield, owner);
            // Revert to the pre-move zone and incarnation.
            let Some(obj) = state.objects.get_mut(&object_id) else {
                return false;
            };
            obj.zone = destination;
            obj.incarnation = pre_move_incarnation;
            // Clear attachment since the Aura never entered attached.
            obj.attached_to = None;
            // Add to destination zone list.
            crate::game::zones::add_to_zone(state, object_id, destination, owner);
        }
    }

    // CR 603.6c: drop the never-entered permanent from the trigger index, as
    // every battlefield exit does (`zones::move_to_zone`); leaving it indexed
    // makes the next event consult read an off-battlefield candidate.
    state.trigger_index.remove(object_id);

    // CR 400.7: tombstone the phantom entry's ledger rows. The zone-change
    // ledger cannot lose a row without shifting the indices later rows and
    // events carry, so its row becomes a same-zone no-op no incarnation-keyed
    // entry lookup matches; the battlefield-entry ledger is unindexed, so its
    // row (the object's newest — this paused member is current) is removed.
    if let Some(record) = state
        .zone_changes_this_turn
        .iter_mut()
        .rev()
        .find(|record| {
            record.object_id == object_id
                && record.to_zone == Zone::Battlefield
                && record.entered_incarnation == Some(phantom_incarnation)
        })
    {
        record.entered_incarnation = None;
        record.to_zone = destination.unwrap_or(origin_zone);
    }
    if let Some(index) = state
        .battlefield_entries_this_turn
        .iter()
        .rposition(|record| record.object_id == object_id)
    {
        state.battlefield_entries_this_turn.remove(index);
    }

    // Remove the entry ZoneChanged event from the main events vec.
    // The event was generated during the original move_to_zone call.
    events.retain(|event| {
        !matches!(
            event,
            GameEvent::ZoneChanged { record, .. }
                if record.trigger_source_context()
                    .is_some_and(|ctx| ctx.identity.reference == member)
        )
    });

    // Mark the paused delivery as Remained with empty events.
    let _ = state.capture_paused_zone_change_delivery_for_member(object_id, &[]);

    // CR 613.1: re-derive layers and the derived indexes (trigger and static)
    // on the board without the phantom permanent, so no remaining object
    // keeps a characteristic its statics gave it.
    crate::game::layers::mark_layers_full(state);
    crate::game::layers::flush_layers(state);

    true
}

/// CR 306.5b + CR 310.4b: a planeswalker / battle has the intrinsic "enters
/// with" loyalty / defense counters; CR 306.5c + CR 310.4c: on the battlefield
/// its loyalty / defense IS that counter count, so a forced placement installs
/// the printed number (CR 122.6 + CR 122.6a: the controller puts them).
/// Installed as an accepted addition — no CR 614 consult, so the DebugCommand
/// arm never parks a CR 616.1 choice. Face counters only: CR 306.5b / CR 310.4b
/// are themselves replacement effects (CR 614.1c), installed here only because
/// CR 306.5c / CR 310.4c make their counter count the permanent's loyalty /
/// defense; the other intrinsic enters-with replacements — Ravenous
/// (CR 702.156a) and Saga lore (CR 714.3a) — set no characteristic and stay
/// skipped with the rest of the CR 614 consult.
fn install_intrinsic_characteristic_counters(
    state: &mut GameState,
    object_id: ObjectId,
    events: &mut Vec<GameEvent>,
) {
    let Some(obj) = state.objects.get(&object_id) else {
        return;
    };
    let controller = obj.controller;
    let counters = crate::game::printed_cards::intrinsic_face_entry_counters(
        obj.printed_loyalty,
        obj.loyalty,
        None,
        obj.defense,
    );
    for (counter_type, count) in counters {
        crate::game::effects::counters::apply_counter_addition(
            state,
            controller,
            object_id,
            counter_type,
            count,
            events,
        );
    }
}

/// Result of a batch zone-move (`move_objects_simultaneously_then`).
pub(crate) enum BatchMoveResult {
    /// Every requested object and any inline completion tail were delivered.
    Done,
    /// A choice paused the batch or its inline completion tail.
    /// `state.waiting_for` already names the prompt, and the undelivered tail
    /// rides the batch owner until `drain_pending_batch_deliveries` resumes it.
    NeedsChoice,
}

/// Result of [`move_objects_simultaneously`], whose caller may hang its own
/// [`BatchCompletion`] on a pause ([`defer_completion_on_paused_move`]).
pub(crate) enum SimultaneousMoveResult {
    /// Every requested object was delivered.
    Done,
    /// A member's delivery paused on a player choice; the value locates the
    /// checked owner even when the member's child stack holds the prompt.
    NeedsChoice(crate::types::game_state::ParkedBatchOwner),
}

/// Where a paused move's caller hangs its [`BatchCompletion`]
/// ([`defer_completion_on_paused_move`]).
#[derive(Clone, Copy, Debug)]
pub(crate) enum PausedMoveOwner {
    /// The owner [`move_objects_simultaneously`] parked for the batch.
    Batch(crate::types::game_state::ParkedBatchOwner),
    /// A single [`move_object`], which parks no owner of its own. Its child
    /// stack begins at this boundary, captured before the move.
    Single(crate::types::resolution::ChildStackDepth),
}

impl PausedMoveOwner {
    /// A single move about to run: capture where its child stack will begin.
    pub(crate) fn single(state: &GameState) -> Self {
        Self::Single(state.resolution_stack.capture_child_boundary())
    }
}

/// Internal batch-loop result carrying the one logical zone-change owner until
/// its true completion. A pause moves that exact owner into
/// `PendingBatchDeliveries`, rather than reconstructing a tail-only group.
pub(crate) enum BatchDeliveryResult {
    Done(Box<LogicalZoneChangeGroup>),
    /// The exact checked boundary of the parked owner.
    NeedsChoice(crate::types::game_state::ParkedBatchOwner),
}

/// Whether a delivery loop began a new child batch or resumed its active owner.
/// This is structural state, not a boolean: a new batch must not overwrite an
/// outer BatchDelivery parent, while a resumed batch must replace its exact
/// owner in place when it pauses again.
#[derive(Clone, Copy)]
enum BatchDeliveryParking {
    NewChild,
    /// Re-park the exact owner captured before producing delivery children.
    ReparkOwner(RetainedBatchOwner),
}

/// CR 603.10a batch entry: move many objects to one destination through the
/// pipeline as a single simultaneous departure batch (the mill / mass-bounce /
/// SBA pattern). Each object runs through `move_object`, so per-object `Moved`
/// redirects (Rest in Peace / Leyline of the Void class) fire on every one;
/// after the batch completes, its logical owner derives the CR 603.10a
/// co-departure set from exactly the originally announced battlefield members.
/// Nonbattlefield batches such as a mill receive an owner with an empty
/// prospective-member set while still retaining their exact event occurrences.
///
/// On a mid-batch CR 616.1 ordering choice the surfaced prompt is parked and the
/// undelivered tail is stashed in the active `BatchDelivery` frame; the resume
/// path drains it (`drain_pending_batch_deliveries`). The owner crosses that
/// boundary unchanged, so its final settlement covers the whole batch rather
/// than one delivered segment. A pause names where that owner was parked, so a
/// caller that hangs its own completion on the pause addresses that exact owner.
pub(crate) fn move_objects_simultaneously(
    state: &mut GameState,
    reqs: Vec<ZoneMoveRequest>,
    events: &mut Vec<GameEvent>,
) -> SimultaneousMoveResult {
    match move_objects_returning_group(state, reqs, events) {
        BatchDeliveryResult::Done(_) => SimultaneousMoveResult::Done,
        BatchDeliveryResult::NeedsChoice(parked) => SimultaneousMoveResult::NeedsChoice(parked),
    }
}

/// Keep the owning group on either result, for an instruction which must
/// discharge a member obligation before it advances to its next request.
pub(crate) fn move_objects_returning_group(
    state: &mut GameState,
    reqs: Vec<ZoneMoveRequest>,
    events: &mut Vec<GameEvent>,
) -> BatchDeliveryResult {
    deliver_simultaneous_batch(
        state,
        reqs,
        BatchAdmission::Ordinary,
        Vec::new(),
        None,
        &mut None,
        None,
        None,
        events,
    )
}

/// CR 608.2f + CR 616.1: a single counter instruction consults its
/// physical stack departures together, even when (for example) flashback
/// sends one to exile and the others were announced for the graveyard.
pub(crate) fn move_countered_population(
    state: &mut GameState,
    requests: Vec<ZoneMoveRequest>,
    events: &mut Vec<GameEvent>,
) -> BatchDeliveryResult {
    deliver_simultaneous_batch(
        state,
        requests,
        BatchAdmission::CounteredSpells,
        Vec::new(),
        None,
        &mut None,
        None,
        None,
        events,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BatchAdmission {
    Ordinary,
    CounteredSpells,
}

/// CR 603.10a + CR 616.1: As [`move_objects_simultaneously`], but runs a typed
/// post-loop cleanup ([`BatchCompletion`]) exactly once after every object in the
/// batch has been delivered — whether the batch completes synchronously or is
/// paused mid-pile by a per-card CR 616.1 ordering choice and finished by the
/// drain path. This is the rest-pile entry (surveil graveyard pile + kept-on-top
/// reorder; manifest dread graveyard pile + reveal-marker cleanup): the moves run
/// through the pipeline so each card's `Moved` redirects fire, and the cleanup
/// that used to run inline at the end of the loop now rides on the parked tail so
/// a pause can never run it early or twice. Its return value covers the whole
/// delivery, including an inline completion tail: `Done` means that tail also
/// settled; `NeedsChoice` means a CR 616.1 replacement choice parked it. Callers
/// may therefore restore priority or run their own tail only after `Done`.
///
/// A batch that also reorders a library as one instruction passes that reorder
/// to [`move_objects_simultaneously_settling_then`]; it must never finish the
/// reorder after this call returns (see that function for why).
pub(crate) fn move_objects_simultaneously_then(
    state: &mut GameState,
    reqs: Vec<ZoneMoveRequest>,
    completion: Option<BatchCompletion>,
    events: &mut Vec<GameEvent>,
) -> BatchMoveResult {
    move_arranged_batch_then(
        state,
        reqs,
        Vec::new(),
        completion,
        None,
        None,
        None,
        events,
    )
}

/// CR 701.20d + CR 603.10a + CR 616.1: As [`move_objects_simultaneously_then`],
/// additionally owning the whole-library reorder this instruction performs.
///
/// `library_reorder` settles BEFORE `completion` runs on BOTH completion paths:
/// here on the synchronous path, and in `drain_pending_batch_deliveries` after a
/// replacement-paused delivery. A reveal-until rest pile's completion is its
/// reveal-marker cleanup, so settling afterwards would find the markers already
/// cleared and leave every reordered card revealed at its new position while it
/// keeps its old occurrence (CR 701.20d requires the opposite: a reordered
/// revealed card stops being revealed and becomes a new object). A caller that
/// finished the reorder after this function returned would also lose it when the
/// completion parks a child operation of its own, because that pause owns a new
/// batch record rather than this instruction's reorder.
pub(crate) fn move_objects_simultaneously_settling_then(
    state: &mut GameState,
    reqs: Vec<ZoneMoveRequest>,
    library_reorder: Option<crate::types::game_state::LibraryReorderOperation>,
    completion: Option<BatchCompletion>,
    component_delivery_parent: Option<PendingComponentDeliveryParent>,
    events: &mut Vec<GameEvent>,
) -> BatchMoveResult {
    move_arranged_batch_then(
        state,
        reqs,
        Vec::new(),
        completion,
        component_delivery_parent,
        library_reorder,
        None,
        events,
    )
}

/// CR 401.4: retain the owner's submitted physical-card order through delivery,
/// together with the whole-library reorder the instruction performs (CR 701.20d).
pub(crate) fn move_owner_arranged_batch_then(
    state: &mut GameState,
    reqs: Vec<ZoneMoveRequest>,
    arrangements: Vec<StagedLibraryArrangement>,
    library_reorder: Option<crate::types::game_state::LibraryReorderOperation>,
    completion: Option<BatchCompletion>,
    events: &mut Vec<GameEvent>,
) -> BatchMoveResult {
    move_arranged_batch_then(
        state,
        reqs,
        arrangements,
        completion,
        None,
        library_reorder,
        None,
        events,
    )
}

pub(crate) fn move_component_batch_then(
    state: &mut GameState,
    reqs: Vec<ZoneMoveRequest>,
    departure: ObjectIncarnationRef,
    component_delivery_parent: Option<PendingComponentDeliveryParent>,
    events: &mut Vec<GameEvent>,
) -> BatchMoveResult {
    move_arranged_batch_then(
        state,
        reqs,
        Vec::new(),
        None,
        component_delivery_parent,
        None,
        Some(departure),
        events,
    )
}

#[allow(clippy::too_many_arguments)]
fn move_arranged_batch_then(
    state: &mut GameState,
    reqs: Vec<ZoneMoveRequest>,
    arrangements: Vec<StagedLibraryArrangement>,
    completion: Option<BatchCompletion>,
    component_delivery_parent: Option<PendingComponentDeliveryParent>,
    library_reorder: Option<crate::types::game_state::LibraryReorderOperation>,
    merged_departure: Option<ObjectIncarnationRef>,
    events: &mut Vec<GameEvent>,
) -> BatchMoveResult {
    let mut completion = completion;
    match deliver_simultaneous_batch(
        state,
        reqs,
        BatchAdmission::Ordinary,
        arrangements,
        library_reorder,
        &mut completion,
        component_delivery_parent,
        merged_departure,
        events,
    ) {
        BatchDeliveryResult::Done(group) => {
            completion.map_or(BatchMoveResult::Done, |mut completion| {
                crate::types::game_state::settle_batch_delivery_outcome(
                    &mut completion,
                    state,
                    &group,
                    &[],
                );
                run_batch_completion(state, completion, events)
            })
        }
        BatchDeliveryResult::NeedsChoice(_) => BatchMoveResult::NeedsChoice,
    }
}

#[allow(clippy::too_many_arguments)]
fn deliver_simultaneous_batch(
    state: &mut GameState,
    mut reqs: Vec<ZoneMoveRequest>,
    admission: BatchAdmission,
    arrangements: Vec<StagedLibraryArrangement>,
    library_reorder: Option<crate::types::game_state::LibraryReorderOperation>,
    completion: &mut Option<BatchCompletion>,
    mut component_delivery_parent: Option<PendingComponentDeliveryParent>,
    merged_departure: Option<ObjectIncarnationRef>,
    events: &mut Vec<GameEvent>,
) -> BatchDeliveryResult {
    let event_start = events.len();
    let zone_change_record_start = state.zone_changes_this_turn.len();
    // CR 730.3a: positional component moves need approval before their owner
    // can arrange the cards that will enter the library.
    // Ordinary staged populations retain their existing admission policy.
    let delegated = component_delivery_parent.is_some();
    let component_family = reqs
        .iter()
        .all(|req| matches!(req.cause, ZoneChangeCause::MergedComponentRouting));
    let arrangement_seeds = component_delivery_parent
        .as_ref()
        .map_or(arrangements.as_slice(), |link| {
            link.inherited_arrangements.as_slice()
        });
    let mut departure_snapshot = merged_departure
        .and_then(|identity| zones::simultaneous_departure_combat(state, identity))
        .cloned();
    let staged_entry = if (admission == BatchAdmission::CounteredSpells
        || staged_batch_admission(state, &reqs))
        && (!delegated || component_family)
        && (!component_family
            || component_arrangement_admission(
                state,
                &reqs,
                arrangement_seeds,
                component_delivery_parent.as_ref(),
            )) {
        // CR 401.4 + CR 730.3a: the rank seed is private. Only the insertion
        // slots may use it, never the order of consultations or public events.
        if !delegated
            && arrangement_seeds.iter().any(|arrangement| {
                arrangement
                    .batch
                    .members
                    .iter()
                    .any(|entry| entry.departing_permanent.is_some())
            })
        {
            reqs.sort_unstable_by_key(|request| request.object_id);
        }
        let arrangements = component_delivery_parent
            .as_ref()
            .map_or(arrangements, |link| link.inherited_arrangements.clone());
        if let Some(departure) = merged_departure {
            lead_with_merge_survivor(&mut reqs, departure.object_id);
        }
        let mut staged = new_staged_batch(state, &reqs, arrangements);
        if admission == BatchAdmission::CounteredSpells {
            for member in &mut staged.members {
                member.expected_origin = Some(Zone::Stack);
            }
        }
        if let Some(departure) = merged_departure {
            for member in &mut staged.members {
                member.merged_departure = Some(departure);
            }
        }
        Some(staged)
    } else {
        if let Some(departure) = merged_departure {
            if departure_snapshot.is_none() {
                departure_snapshot = zones::observe_serial_merged_departure(state, departure);
            }
            crate::game::merge::detach_merge_for_serial_delivery(state, departure.object_id);
        }
        None
    };
    // A batch may be heterogeneous: each request announces its own destination.
    let announced: Vec<ZoneChangeAnnouncement> = reqs
        .iter()
        .map(|r| ZoneChangeAnnouncement {
            object_id: r.object_id,
            to: r.to,
        })
        .collect();
    let mut logical_zone_change_group =
        crate::game::triggers::allocate_logical_zone_change_group(state, &announced);
    // CR 730.3: component routing delivers the exact surviving object's
    // departure. Carry the observation from the parent or before the split.
    if let Some(snapshot) = departure_snapshot.filter(|snapshot| {
        logical_zone_change_group
            .prospective_battlefield_members
            .iter()
            .any(|member| member.identity == snapshot.identity)
    }) {
        logical_zone_change_group
            .departure_combat
            .retain(|member| member.identity != snapshot.identity);
        logical_zone_change_group.departure_combat.push(snapshot);
    }
    let group_id = logical_zone_change_group.logical_group_id;
    let staged_parent = if staged_entry.is_some() {
        component_delivery_parent.take()
    } else {
        None
    };
    let destination = reqs.first().map(|r| r.to);
    // CR 614.12 + CR 614.1c: a simultaneous battlefield batch (Dig kept cards)
    // snapshots the pre-entry battlefield before its first member enters. The
    // batch frame owns the snapshot from the start, so a replacement pause
    // re-parks it (see `stash_batch_tail`) and the resume never re-captures it.
    let pre_entry_battlefield = crate::game::engine_replacement::pre_entry_snapshot_for_entry(
        state,
        reqs.iter()
            .filter(|request| request.to == Zone::Battlefield)
            .map(|request| request.object_id),
        Zone::Battlefield,
    );
    let parking = if pre_entry_battlefield.is_some() {
        state
            .resolution_stack
            .park_batch_owner(PendingBatchDeliveries {
                component_delivery_parent: None,
                staged: None,
                library_reorder: None,
                logical_zone_change_group: logical_zone_change_group.clone(),
                paused_current: None,
                remaining: Vec::new(),
                destination: destination.unwrap_or(Zone::Battlefield),
                source_id: None,
                enter_tapped: EtbTapState::Unspecified,
                exile_tracking: ZoneDeliveryExileTracking::None,
                library_placement: None,
                completion: None,
                replacement_applied: HashSet::new(),
                requests: Vec::new(),
                attempted: Vec::new(),
                zone_change_record_start,
                deferred_events: Vec::new(),
                pre_entry_battlefield,
            })
            .expect("a snapshot-owning batch parks as the active owner");
        BatchDeliveryParking::ReparkOwner(
            state
                .resolution_stack
                .capture_retained_batch_owner(group_id)
                .expect("snapshot-owning batch captures its active owner"),
        )
    } else {
        BatchDeliveryParking::NewChild
    };
    let owns_pre_entry_snapshot = matches!(parking, BatchDeliveryParking::ReparkOwner(_));
    match deliver_batch(
        state,
        reqs,
        logical_zone_change_group,
        parking,
        staged_entry,
        staged_parent,
        completion,
        component_delivery_parent.as_ref(),
        events,
    ) {
        BatchDeliveryResult::Done(mut logical_zone_change_group) => {
            if owns_pre_entry_snapshot {
                // The simultaneous entry is over; the snapshot ends with it.
                state
                    .take_active_batch_delivery()
                    .expect("snapshot-owning batch frame must be the active owner");
            }
            // CR 730.3 + CR 603.2c: a component batch that delivers for an
            // announcing owner leaves its events in that owner's slice; the
            // owner collects the one departure once. Only an unowned move's
            // component batch is its own collector.
            if !delegated {
                crate::game::triggers::complete_logical_zone_trigger_collection(
                    state,
                    &mut logical_zone_change_group,
                    &mut events[event_start..],
                )
                .expect("completed batch owns every terminal zone-change outcome");
                crate::game::triggers::mark_logical_zone_events_consumed_before_priority(
                    state,
                    &logical_zone_change_group,
                    &events[event_start..],
                    crate::game::triggers::ConsumedTriggerEventScope::AllCollectors,
                );
            }
            // CR 701.20d + CR 616.1: every member of this library placement is
            // now in place, so the whole-library reorder it performed settles
            // before the completion's reveal cleanup / reveal-marker retirement.
            if let Some(library_reorder) = library_reorder {
                library_reorder.finish(state);
            }
            BatchDeliveryResult::Done(logical_zone_change_group)
        }
        BatchDeliveryResult::NeedsChoice(parked) => {
            // `deliver_batch` always stashes the exact owner, including when the
            // paused object was the last member and the undelivered tail is empty.
            // Attach the completion to that same owner so its drain can run it
            // once, after logical settlement.
            let pending = parked_batch_record(state, parked);
            if pending.staged.is_none() {
                pending.component_delivery_parent = component_delivery_parent;
                pending.completion = completion.take();
            }
            // CR 701.20d + CR 616.1: the reorder rides the same parked owner; its
            // drain settles the reorder before running this completion.
            pending.library_reorder = library_reorder;
            if pending.staged.is_none() {
                pending.attempted = announced
                    .into_iter()
                    .map(|member| member.object_id)
                    .collect();
            }
            pending.zone_change_record_start = zone_change_record_start;
            pending.deferred_events.extend(events.drain(event_start..));
            BatchDeliveryResult::NeedsChoice(parked)
        }
    }
}

/// Access the exact parked batch, even when its member's prompt-owning child
/// stack sits above it.
fn parked_batch_record(
    state: &mut GameState,
    parked: crate::types::game_state::ParkedBatchOwner,
) -> &mut PendingBatchDeliveries {
    state
        .resolution_stack
        .retained_batch_delivery_owner_mut(&parked.0)
        .expect("a paused batch retains its checked logical owner")
}

/// CR 603.10a + CR 616.1: Dispatch a [`BatchCompletion`] to its post-loop
/// behavior. The data lives in `types::game_state`; the behavior lives in
/// `engine_resolution_choices` (kept-card placement / reveal-marker cleanup +
/// continuation drain) so this module stays free of resolution semantics.
fn run_batch_completion(
    state: &mut GameState,
    completion: BatchCompletion,
    events: &mut Vec<GameEvent>,
) -> BatchMoveResult {
    crate::game::engine_resolution_choices::run_batch_completion(state, completion, events)
}

/// CR 303.4f / CR 616.1 + CR 603.10a: Hang a [`BatchCompletion`] off the current
/// pause so the drain runs it once the paused move resolves. A single-object
/// [`move_object`] pause (an as-enters aura host pick or a replacement-ordering
/// prompt) does not stash a batch tail, so this creates an empty-`remaining`
/// record carrying only the completion; the drain delivers nothing and runs the
/// completion. Used by the reveal-until / dig kept-card sites to defer the
/// rest-pile move when the kept card's battlefield entry pauses. The record is
/// the top one; a kept card whose entry can pause on a prompt one of its own
/// frames owns uses [`defer_completion_on_paused_move`] instead.
pub(crate) fn defer_completion_on_pause(state: &mut GameState, completion: BatchCompletion) {
    // The destination is irrelevant for an empty tail (no object re-delivers).
    ensure_batch_record(state, Zone::Graveyard).completion = Some(completion);
}

/// CR 706.6 + CR 614.12a: As [`defer_completion_on_pause`], on the record
/// `owner` names. A batch's completion rides on the owner
/// [`move_objects_simultaneously`] parked, wherever it was parked. A single
/// move's standalone record is parked like a batch owner
/// (`GameState::park_batch_delivery_for_paused_member`) at the boundary captured
/// before the move: beneath the entrant's whole child stack when the entrant's
/// as-enters choice is owned by one of its frames (a tied roll's ignore choice,
/// CR 706.6), so the completion runs only once that entry has completed, and on
/// top otherwise.
pub(crate) fn defer_completion_on_paused_move(
    state: &mut GameState,
    owner: PausedMoveOwner,
    completion: BatchCompletion,
) {
    // The destination is irrelevant for an empty tail (no object re-delivers).
    let parked = match owner {
        PausedMoveOwner::Batch(parked) => parked,
        PausedMoveOwner::Single(move_stack_start)
            if state.resolution_stack.capture_child_boundary() > move_stack_start
                && state.active_batch_delivery().is_some() =>
        {
            // A single move can create a component batch. Attach there only
            // when this move raised the owner, not to an enclosing batch.
            let group = state
                .active_batch_delivery()
                .expect("active owner exists")
                .logical_zone_change_group
                .logical_group_id;
            crate::types::game_state::ParkedBatchOwner(
                state
                    .resolution_stack
                    .capture_retained_batch_owner(group)
                    .expect("paused move retains its checked owner"),
            )
        }
        PausedMoveOwner::Single(move_stack_start) => {
            let pending = standalone_batch_record(state, Zone::Graveyard);
            state.park_batch_delivery_for_paused_member(pending, move_stack_start)
        }
    };
    parked_batch_record(state, parked).completion = Some(completion);
}

/// Return the live parked-batch record, creating an empty-tail one only for a
/// standalone paused delivery that needs a [`BatchCompletion`]. A batch pause
/// always arrives here with its original logical owner already stashed.
fn ensure_batch_record(state: &mut GameState, destination: Zone) -> &mut PendingBatchDeliveries {
    if state.active_batch_delivery().is_none() {
        let pending = standalone_batch_record(state, destination);
        state.push_batch_delivery(pending);
    }
    state
        .active_batch_delivery_mut()
        .expect("pending batch record was just initialized")
}

/// An empty-tail record for a standalone paused delivery, which carries only a
/// [`BatchCompletion`] and the paused replacement's delivery, if any.
fn standalone_batch_record(state: &mut GameState, destination: Zone) -> PendingBatchDeliveries {
    let zone_change_record_start = state.zone_changes_this_turn.len();
    let paused_current = state.pending_zone_change_delivery_from_replacement();
    // The paused delivery is announced to the zone its proposed event moves it to.
    let announced = paused_current
        .iter()
        .filter_map(|delivery| match delivery.expected_event {
            ProposedEvent::ZoneChange { to, .. } => Some(ZoneChangeAnnouncement {
                object_id: delivery.member.object_id,
                to,
            }),
            ProposedEvent::Damage { .. }
            | ProposedEvent::Draw { .. }
            | ProposedEvent::SearchFound { .. }
            | ProposedEvent::Scry { .. }
            | ProposedEvent::Mill { .. }
            | ProposedEvent::CoinFlip { .. }
            | ProposedEvent::RollDice { .. }
            | ProposedEvent::Explore { .. }
            | ProposedEvent::Connive { .. }
            | ProposedEvent::Proliferate { .. }
            | ProposedEvent::LifeGain { .. }
            | ProposedEvent::LifeLoss { .. }
            | ProposedEvent::AddCounter { .. }
            | ProposedEvent::RemoveCounter { .. }
            | ProposedEvent::MoveCounter { .. }
            | ProposedEvent::CreateToken { .. }
            | ProposedEvent::TokenEntry { .. }
            | ProposedEvent::OutsideGameCardEntry { .. }
            | ProposedEvent::Discard { .. }
            | ProposedEvent::Tap { .. }
            | ProposedEvent::Untap { .. }
            | ProposedEvent::TurnFaceUp { .. }
            | ProposedEvent::Destroy { .. }
            | ProposedEvent::Sacrifice { .. }
            | ProposedEvent::BeginTurn { .. }
            | ProposedEvent::BeginPhase { .. }
            | ProposedEvent::ProduceMana { .. }
            | ProposedEvent::EmptyManaPool { .. }
            | ProposedEvent::Planeswalk { .. }
            | ProposedEvent::Attach { .. } => None,
        })
        .collect::<Vec<_>>();
    let logical_zone_change_group =
        crate::game::triggers::allocate_logical_zone_change_group(state, &announced);
    PendingBatchDeliveries {
        library_reorder: None,
        component_delivery_parent: None,
        logical_zone_change_group,
        paused_current,
        remaining: Vec::new(),
        destination,
        source_id: None,
        enter_tapped: EtbTapState::Unspecified,
        exile_tracking: ZoneDeliveryExileTracking::None,
        library_placement: None,
        completion: None,
        replacement_applied: HashSet::new(),
        requests: Vec::new(),
        attempted: Vec::new(),
        zone_change_record_start,
        deferred_events: Vec::new(),
        staged: None,
        pre_entry_battlefield: None,
    }
}

/// CR 603.6a + CR 603.6d + CR 614.12a: the prospective entrants of one
/// simultaneous zone change, published while each of its members is delivered
/// so an as-enters roll made during that delivery is not observed by a
/// co-entrant (`simultaneous_entrants_of`). A delivery loop collects them once,
/// before its first member, and every member's delivery reuses that one list.
/// CR 603.10a + CR 608.2h: the same delivery window publishes the departing
/// member's combat and copy observations before the move writes its record.
pub(crate) struct SimultaneousEntrants {
    entrants: Vec<ObjectId>,
    announced: crate::types::game_state::LazyBoxedVec<ObjectIncarnationRef>,
    departure_combat: Vec<crate::types::game_state::DepartureCombatSnapshot>,
}

impl SimultaneousEntrants {
    /// The group's delivery-time observations.
    pub(crate) fn of(group: &LogicalZoneChangeGroup) -> Self {
        Self {
            entrants: group
                .prospective_entrants
                .iter()
                .map(|member| member.identity.object_id)
                .collect(),
            announced: crate::types::game_state::LazyBoxedVec::from(
                group.announced_members().to_vec(),
            ),
            departure_combat: group.departure_combat.clone(),
        }
    }

    /// Deliver one member with its group's observations published. Swapping
    /// the entrants preserves the existing allocation. A nested delivery
    /// publishes its own observations and restores the outer window.
    pub(crate) fn deliver_member<R>(
        &mut self,
        state: &mut GameState,
        member: ObjectId,
        deliver: impl FnOnce(&mut GameState) -> R,
    ) -> R {
        std::mem::swap(&mut state.active_simultaneous_entrants, &mut self.entrants);
        state
            .active_simultaneous_announced_members
            .swap(&mut self.announced);
        let previous = std::mem::replace(
            &mut state.active_departure_combat,
            self.departure_combat
                .iter()
                .find(|snapshot| snapshot.identity.object_id == member)
                .cloned()
                .map(Box::new),
        );
        let result = deliver(state);
        state.active_departure_combat = previous;
        state
            .active_simultaneous_announced_members
            .swap(&mut self.announced);
        std::mem::swap(&mut state.active_simultaneous_entrants, &mut self.entrants);
        result
    }
}

/// CR 603.6a + CR 603.6d + CR 614.12a: the permanents that the one event
/// putting `entrant` onto the battlefield can put there, `entrant` among them.
/// Empty when no logical owner is delivering it (a single put). An inline
/// owner publishes them; a parked owner holds them on its frame. A token copy
/// still being created is listed with the tokens its creating effect has
/// already created.
///
/// Every listed id was off the battlefield when the change was announced, so a
/// listed id now on the battlefield entered through this change.
pub(crate) fn simultaneous_entrants_of(state: &GameState, entrant: ObjectId) -> Vec<ObjectId> {
    if state
        .liminal_entries
        .get(&entrant)
        .is_some_and(|entry| entry.object.is_token_projection())
        || state.last_created_token_ids.contains(&entrant)
    {
        let mut entrants =
            crate::game::effects::token_copy::entering_token_co_entrants(state, entrant);
        entrants.push(entrant);
        return entrants;
    }
    if state.active_simultaneous_entrants.contains(&entrant) {
        return state.active_simultaneous_entrants.clone();
    }
    state
        .resolution_stack
        .paused_owner_group_of(entrant)
        .map(|group| {
            group
                .prospective_entrants
                .iter()
                .map(|member| member.identity.object_id)
                .collect()
        })
        .unwrap_or_default()
}

/// CR 603.2c + CR 730.3: retain one delivered segment on its logical owner and
/// collect the occurrences selected by `collector` there. A component batch
/// delivering for an announcing owner (`handback`) retains without collecting,
/// regardless of occurrence policy; the announcing owner alone collects the
/// handed-back departure.
fn retain_batch_segment(
    state: &mut GameState,
    group: &mut LogicalZoneChangeGroup,
    events: &[GameEvent],
    handback: Option<&PendingComponentDeliveryParent>,
    collector: crate::game::triggers::EntryOccurrenceCollector,
) -> Result<(), String> {
    match handback {
        None => crate::game::triggers::append_and_collect_logical_zone_trigger_segment_for(
            state, group, events, collector,
        ),
        Some(_) => group.append_delivery_events(events),
    }
}

/// CR 730.3 + CR 616.1: the boundary a paused member leaves on the logical owner
/// that announced it. A merged member whose component batch parked is named by
/// that child's link to this owner, so the owner parks the original member's
/// boundary, never the component's. Otherwise the replacement record's boundary
/// is authoritative, else the request-derived boundary with its delivered slice.
pub(crate) fn parked_member_boundary(
    state: &GameState,
    owner: LogicalZoneChangeGroupId,
    anticipated: Option<PendingZoneChangeDelivery>,
    delivery_events: &[GameEvent],
) -> Option<PendingZoneChangeDelivery> {
    state
        .active_batch_delivery()
        .and_then(|child| child.component_delivery_parent.as_ref())
        .filter(|link| link.parent_group_id == owner)
        .map(|link| PendingZoneChangeDelivery::new(link.member, link.expected_event.clone()))
        .or_else(|| state.pending_zone_change_delivery_from_replacement())
        .or_else(|| {
            anticipated.map(|mut boundary| {
                boundary.append_delivery_events(delivery_events);
                boundary
            })
        })
}

/// CR 603.10a + CR 616.1: shared batch delivery loop. Runs each request through
/// `move_object_with_terminal`; on a pause, parks the prompt and stashes the
/// undelivered tail with each request's exact heterogeneous context. The exact
/// same logical owner flows into the parked record, which settles only after
/// every requested move has a terminal result.
///
/// CR 730.3 + CR 603.2c: `handback` names the logical owner a merged
/// permanent's component batch delivers for. That owner alone collects the
/// departure's triggers, so a handed-back batch retains its segments without
/// collecting them.
#[allow(clippy::too_many_arguments)]
fn deliver_batch(
    state: &mut GameState,
    reqs: Vec<ZoneMoveRequest>,
    mut logical_zone_change_group: LogicalZoneChangeGroup,
    parking: BatchDeliveryParking,
    staged_entry: Option<StagedBatchDelivery>,
    staged_parent: Option<PendingComponentDeliveryParent>,
    completion: &mut Option<BatchCompletion>,
    handback: Option<&PendingComponentDeliveryParent>,
    events: &mut Vec<GameEvent>,
) -> BatchDeliveryResult {
    if let Some(staged) = staged_entry {
        debug_assert!(matches!(parking, BatchDeliveryParking::NewChild));
        return deliver_staged_batch_entry(
            state,
            reqs,
            logical_zone_change_group,
            staged,
            staged_parent,
            completion,
            events,
        );
    }
    let segment_start = events.len();
    let mut entrants = SimultaneousEntrants::of(&logical_zone_change_group);
    let mut queue = reqs.into_iter();
    while let Some(req) = queue.next() {
        let destination = req.to;
        let face_down_in_exile = req.face_down_in_exile;
        // CR 701.20b + CR 400.6: In-library reorders are not moves between zones;
        // classify same-library placement before anticipated capture.
        let from_zone = state.objects.get(&req.object_id).map(|o| o.zone);
        let is_same_library = from_zone == Some(Zone::Library) && destination == Zone::Library;
        let anticipated_pause = if is_same_library {
            None
        } else {
            anticipated_zone_change_delivery(state, &req)
        };
        let delivery_start = events.len();
        // CR 706.6 + CR 614.12a: where this member's child stack begins, so a
        // pause on a prompt one of its frames owns parks the batch beneath it.
        let member_stack_start = state.resolution_stack.capture_child_boundary();
        let object_id = req.object_id;
        let owner = anticipated_pause
            .as_ref()
            .map(|paused| MemberDeliveryOwner {
                group: logical_zone_change_group.logical_group_id,
                member: paused.member,
                expected_event: None,
                population_devour_snapshot: None,
                approved_post_replacement: None,
                inherited_arrangements: Vec::new(),
            });
        // CR 508.4: the batch owner resumes a paused member and takes its stamp.
        // CR 603.6a: the member is delivered as part of the batch's one event.
        match entrants.deliver_member(state, object_id, |state| {
            move_batch_member_with_terminal(
                state,
                req,
                PausedEntryAttackSeat::ResumingOwner,
                owner,
                logical_zone_change_group.announced_members(),
                events,
            )
        }) {
            ZoneMoveTerminalResult::Completed(completion) => {
                logical_zone_change_group
                    .record_delivery_completion(object_id, completion)
                    .expect("batch member records its exact terminal outcome");
            }
            ZoneMoveTerminalResult::NeedsChoice(_) => {
                // CR 616.1: `move_object` already parked the surfaced prompt
                // (centralized park at its `replace_event` NeedsChoice arm);
                // stash the rest of the batch so no object strands. The paused
                // object rides in `state.pending_replacement` and is delivered
                // by the resume path.
                let mut paused_current = parked_member_boundary(
                    state,
                    logical_zone_change_group.logical_group_id,
                    anticipated_pause,
                    &events[delivery_start..],
                )
                .expect("parked batch zone change must retain an exact boundary");
                paused_current.face_down_in_exile = face_down_in_exile;
                retain_batch_segment(
                    state,
                    &mut logical_zone_change_group,
                    &events[segment_start..delivery_start],
                    handback,
                    crate::game::triggers::EntryOccurrenceCollector::Owner,
                )
                .expect("paused batch retains its exact delivered segment");
                let parked = stash_batch_tail(
                    state,
                    logical_zone_change_group,
                    queue.collect(),
                    destination,
                    Some(paused_current),
                    member_stack_start,
                    parking,
                );
                return BatchDeliveryResult::NeedsChoice(parked);
            }
            ZoneMoveTerminalResult::NeedsAuraAttachmentChoice => {
                // CR 303.4f: an aura-host choice flows through
                // `WaitingFor::ReturnAsAuraTarget`, not the replacement-choice
                // resume path. Battlefield-entry batches (reveal-until kept
                // delivery, Dig mass put-all) reach this arm when an entering
                // Aura needs a host; stop and stash the tail so the remainder is
                // delivered when the attachment choice resumes the batch.
                //
                // The stashed tail IS drained correctly on resume: the
                // `ReturnAsAuraTarget` handler (engine.rs:3608-3611) and its
                // chain-resume sibling (engine.rs:3572) both call
                // `drain_pending_batch_deliveries` when
                // `active_batch_delivery().is_some()`, so the aura-attachment
                // pause finishes the parked batch the same way the replacement-
                // choice resume does. (Updated for d5a12b8c6, which added the
                // aura-resume drain; the prior note here that the tail would be
                // "silently drained by the NEXT unrelated resume" is no longer
                // accurate.)
                let paused_current = anticipated_pause.map(|mut boundary| {
                    boundary.append_delivery_events(&events[delivery_start..]);
                    boundary.mark_counted();
                    boundary.face_down_in_exile = face_down_in_exile;
                    boundary
                });
                retain_batch_segment(
                    state,
                    &mut logical_zone_change_group,
                    &events[segment_start..delivery_start],
                    handback,
                    crate::game::triggers::EntryOccurrenceCollector::Owner,
                )
                .expect("paused Aura batch retains its exact delivered segment");
                let parked = stash_batch_tail(
                    state,
                    logical_zone_change_group,
                    queue.collect(),
                    destination,
                    paused_current,
                    member_stack_start,
                    parking,
                );
                return BatchDeliveryResult::NeedsChoice(parked);
            }
        }
    }
    BatchDeliveryResult::Done(Box::new(logical_zone_change_group))
}

// ---------------------------------------------------------------------------
// R4b: retained common approval and private arrangement
// ---------------------------------------------------------------------------

/// CR 616.1: whether `move_arranged_batch_then` admits a request group to the
/// staged common-approval lifecycle.
///
/// This gate admits only Graveyard moves and positioned Library moves; exempt
/// causes remain excluded. Component-family children may enter through
/// `move_arranged_batch_then`; other linked child families retain legacy delivery.
/// This is not the admission policy of `deliver_staged_change_zone_batch`, which
/// also admits Battlefield entries such as Twilight's Call and Devour cohorts.
fn staged_batch_admission(state: &GameState, reqs: &[ZoneMoveRequest]) -> bool {
    !reqs.is_empty()
        && reqs
            .iter()
            .all(|req| state.objects.contains_key(&req.object_id))
        && reqs.iter().all(|req| {
            req.to == Zone::Graveyard || (req.to == Zone::Library && req.placement.is_some())
        })
        && !reqs.iter().any(|req| req.cause.is_exempt())
        // CR 701.20b + CR 701.20d: a batch that reorders a card already in the library keeps
        // main's per-member delivery, which reorders it in announcement order through the
        // library authority (`library_to_library_completion`) and settles the instruction's
        // whole-library reorder (`PendingBatchDeliveries::library_reorder`) once.
        && !reqs.iter().any(|req| {
            req.to == Zone::Library
                && state
                    .objects
                    .get(&req.object_id)
                    .is_some_and(|object| object.zone == Zone::Library)
        })
}

fn component_arrangement_admission(
    state: &GameState,
    reqs: &[ZoneMoveRequest],
    arrangements: &[StagedLibraryArrangement],
    parent: Option<&PendingComponentDeliveryParent>,
) -> bool {
    let positioned = reqs.iter().all(|req| {
        req.to == Zone::Library
            && req.library_shuffle == LibraryShuffleMode::PerObject
            && req
                .placement
                .as_ref()
                .is_some_and(LibraryPosition::is_owner_arrangeable)
    });
    if !positioned {
        return false;
    }
    // CR 401.7: only numbered positions require a stable insertion base.
    let numbered = reqs.iter().all(|req| {
        matches!(
            req.placement,
            Some(LibraryPosition::NthFromTop { .. } | LibraryPosition::BeneathTop { .. })
        ) && reqs.iter().all(|other| {
            state.objects[&req.object_id].owner != state.objects[&other.object_id].owner
                || req.placement == other.placement
        })
    });
    if numbered
        || reqs.iter().all(|req| {
            matches!(
                req.placement,
                Some(LibraryPosition::Top | LibraryPosition::Bottom)
            )
        })
    {
        return true;
    }
    reqs.iter().all(|req| {
        let object = &state.objects[&req.object_id];
        arrangements.iter().any(|arrangement| {
            arrangement.status == StagedArrangementStatus::Submitted
                && arrangement.batch.owner == object.owner
                && Some(&arrangement.position) == req.placement.as_ref()
                && arrangement.batch.members.iter().any(|member| {
                    member.identity == ObjectIncarnationRef::from_object(object)
                        && member.origin == object.zone
                        && parent.is_none_or(|link| member.departing_permanent == Some(link.member))
                })
        })
    })
}

fn is_state_based_death_batch(owner: &PendingBatchDeliveries) -> bool {
    matches!(
        owner.completion.as_ref(),
        Some(BatchCompletion::StateBasedDestroyPopulationSettled { .. })
    )
}

fn staged_segment_collector(
    owner: &PendingBatchDeliveries,
) -> crate::game::triggers::EntryOccurrenceCollector {
    match owner.completion.as_ref() {
        Some(
            BatchCompletion::DestroyPopulationSettled { .. }
            | BatchCompletion::DestroyEventsOnlySettled,
        ) => crate::game::triggers::EntryOccurrenceCollector::AfterSimultaneousEntryEffects,
        Some(BatchCompletion::StateBasedDestroyPopulationSettled { .. }) => {
            crate::game::triggers::EntryOccurrenceCollector::RetainOnly
        }
        _ => crate::game::triggers::EntryOccurrenceCollector::Owner,
    }
}

/// CR 400.3: freeze the original membership, pre-consultation
/// incarnations and recorded owners before the first consultation.
fn new_staged_batch(
    state: &GameState,
    reqs: &[ZoneMoveRequest],
    arrangements: Vec<StagedLibraryArrangement>,
) -> StagedBatchDelivery {
    let members = reqs
        .iter()
        .enumerate()
        .map(|(index, req)| new_staged_member(state, index, req))
        .collect();
    StagedBatchDelivery {
        stage: BatchDeliveryStage::Approving,
        members,
        cursor: 0,
        asking: None,
        arrangements,
        arrangement_cursor: 0,
        population_devour_snapshot: None,
        replacement_destructions: Vec::new(),
        destruction_member_index: None,
    }
}

fn new_staged_member(state: &GameState, index: usize, req: &ZoneMoveRequest) -> StagedBatchMember {
    let object = &state.objects[&req.object_id];
    StagedBatchMember {
        announcement_index: index as u32,
        request: req.to_pending(),
        identity: ObjectIncarnationRef::from_object(object),
        expected_origin: matches!(req.cause, ZoneChangeCause::Discard { .. }).then_some(Zone::Hand),
        owner: object.owner,
        state: StagedBatchMemberState::Unconsulted,
        approved_event: None,
        pending_outcome: None,
        terminal: None,
        operation: StagedMemberOperation::ZoneMove,
        approved_outer: None,
        approved_post_replacement: None,
        held_decision: None,
        blocked: false,
        merged_departure: None,
    }
}

/// Build the one parked owner a staged batch uses for its whole lifecycle.
fn new_staged_owner(
    state: &GameState,
    reqs: &[ZoneMoveRequest],
    logical_zone_change_group: LogicalZoneChangeGroup,
    staged: StagedBatchDelivery,
    component_delivery_parent: Option<PendingComponentDeliveryParent>,
) -> PendingBatchDeliveries {
    let first = reqs.first().expect("admission requires a member");
    let remaining = reqs.iter().map(|req| req.object_id).collect();
    let attempted = reqs.iter().map(|req| req.object_id).collect();
    PendingBatchDeliveries {
        component_delivery_parent,
        library_reorder: None,
        logical_zone_change_group,
        paused_current: None,
        remaining,
        destination: first.to,
        source_id: first.source().filter(|&source| source != first.object_id),
        enter_tapped: first.mods.enter_tapped,
        exile_tracking: first.exile_links.tracking,
        library_placement: first.placement.clone(),
        replacement_applied: first.replacement_applied.clone(),
        completion: None,
        requests: reqs.iter().map(|req| req.to_pending()).collect(),
        attempted,
        zone_change_record_start: state.zone_changes_this_turn.len(),
        deferred_events: Vec::new(),
        staged: Some(staged),
        pre_entry_battlefield: None,
    }
}

/// Recompute the legacy compatibility projection from the staged cursor. The
/// staged payload is authoritative; `requests`/`remaining` are exactly the
/// not-yet-consulted members in announcement order.
fn sync_staged_requests(owner: &mut PendingBatchDeliveries) {
    let remaining: Vec<ObjectId> = {
        let Some(staged) = owner.staged.as_ref() else {
            return;
        };
        staged
            .members
            .iter()
            .filter(|member| member.state == StagedBatchMemberState::Unconsulted)
            .map(|member| member.identity.object_id)
            .collect()
    };
    // Both sides derive from the staged announcement order, so the projection
    // is normally still exactly the ordered subsequence. Keep it by dropping
    // the delivered ids in place (moves, no per-request deep clone) and verify
    // afterwards; only a genuinely reordered projection needs a rebuild.
    let needed: std::collections::HashSet<ObjectId> = remaining.iter().copied().collect();
    owner
        .requests
        .retain(|request| needed.contains(&request.object_id));
    let exact = owner.requests.len() == remaining.len()
        && owner
            .requests
            .iter()
            .zip(
                owner
                    .staged
                    .as_ref()
                    .expect("staged")
                    .members
                    .iter()
                    .filter(|member| member.state == StagedBatchMemberState::Unconsulted),
            )
            .all(|(request, member)| request == &member.request);
    if exact {
        owner.remaining = remaining;
        return;
    }
    let requests: Vec<PendingBatchZoneMoveRequest> = {
        let Some(staged) = owner.staged.as_ref() else {
            return;
        };
        staged
            .members
            .iter()
            .filter(|member| member.state == StagedBatchMemberState::Unconsulted)
            .map(|member| member.request.clone())
            .collect()
    };
    owner.requests = requests;
    owner.remaining = remaining;
}

/// The exact proposal one admitted member is consulted with. Placement-origin
/// members keep the caller's requested position on the proposal (so the final
/// event records it); every other member seeds the retained request context
/// exactly as the generic pipeline constructor does for non-battlefield moves.
struct PreparedBatchMemberEvent {
    proposed: ProposedEvent,
}

fn prepared_batch_member_event(
    state: &GameState,
    request: &ZoneMoveRequest,
    event_members: &[ObjectIncarnationRef],
) -> Option<PreparedBatchMemberEvent> {
    let object = state.objects.get(&request.object_id)?;
    let proposed = prepare_zone_move_proposal(
        state,
        request.object_id,
        object.zone,
        request.to,
        request.source().unwrap_or(request.object_id),
        request.mods.enter_transformed,
        request.mods.enter_tapped,
        request.mods.enters_attacking,
        request.mods.controller_override,
        &request.mods.enter_with_counters,
        request.mods.face_down_profile.as_ref(),
        request.face_down_in_exile,
        request.mods.with_entry_effect.as_deref(),
        request.mods.host_restriction.as_deref(),
        event_members,
        request.mods.chain_referent,
        request.placement.clone(),
        request.library_shuffle,
        request.mods.attach_to,
        MoveActors {
            performed_by: request.mods.performed_by,
            ownership_actor: request.mods.ownership_actor,
        },
        request.replacement_applied.clone(),
    )?;
    Some(PreparedBatchMemberEvent { proposed })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StagedStop {
    Paused,
    Arranging,
    Delivered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StagedConsult {
    Continue,
    Paused,
    AllConsulted,
}

/// CR 603.10a: leaves-the-battlefield abilities look back in time, so every
/// departure of one logical action must reach them as one co-departure batch.
/// A staged owner that parks therefore keeps everything its run produced.
/// Occurrences in `events[run_start..approval_end]` join the batch's logical
/// group through the same retention authority a delivery pause uses. Delegated
/// children retain only; an unlinked owner collects according to its occurrence
/// policy, leaving Destroy's replacement-created entries for the ordinary
/// instruction-aware collector. Settlement still finds every exact incarnation.
/// The segment includes approval-time departures (such as an Umbra's armor
/// destroying its Aura), or a buried owner's whole delivered reconcile run.
/// Its events stay held until settlement; a delivery pause already retained
/// the delivered segment starting at `approval_end`.
fn park_staged_run_events(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    events: &mut Vec<GameEvent>,
    run_start: usize,
    approval_end: usize,
) {
    let collector = staged_segment_collector(owner);
    retain_batch_segment(
        state,
        &mut owner.logical_zone_change_group,
        &events[run_start..approval_end],
        owner.component_delivery_parent.as_ref(),
        collector,
    )
    .expect("paused staged batch retains its exact approval segment");
    owner.deferred_events.extend(events.drain(run_start..));
}

/// CR 702.89a + CR 400.6: a replacement contributes approval work to its
/// lexical owner. Without such an owner, the scalar compatibility path remains.
pub(crate) fn defer_replacement_destruction(
    state: &mut GameState,
    host: ObjectId,
    proposed: ProposedEvent,
) -> Option<ProposedEvent> {
    let Some(output) = state.replacement_destructions.as_mut() else {
        return Some(proposed);
    };
    let host = ObjectIncarnationRef::from_object(&state.objects[&host]);
    let child = proposed.affected_object_id().expect("destruction subject");
    let child = ObjectIncarnationRef::from_object(&state.objects[&child]);
    output
        .pending
        .push((host, PendingZoneChangeDelivery::new(child, proposed)));
    None
}

fn reconcile_replacement_destruction_population(staged: &mut StagedBatchDelivery) {
    replacement::count_replacement_work(|work| {
        work.reconciliation_entries += 1;
        work.destruction_index_builds += 1;
    });
    staged.destruction_member_index = Some(
        staged
            .members
            .iter()
            .enumerate()
            .map(|(index, member)| {
                replacement::count_replacement_work(|work| work.reconciliation_member_visits += 1);
                (member.identity, index)
            })
            .collect(),
    );
}

fn destruction_member_index(
    staged: &mut StagedBatchDelivery,
    identity: ObjectIncarnationRef,
) -> Option<usize> {
    if staged.destruction_member_index.is_none() {
        reconcile_replacement_destruction_population(staged);
    }
    replacement::count_replacement_work(|work| work.destruction_index_lookups += 1);
    staged
        .destruction_member_index
        .as_ref()
        .expect("built")
        .get(&identity)
        .copied()
}

/// CR 400.6 + CR 702.89a: coalesce competing destructions, never deliver
/// during approval or replace an outcome already decided for this incarnation.
/// Returns whether admission withdrew an outstanding decision.
fn admit_replacement_destructions(state: &GameState, owner: &mut PendingBatchDeliveries) -> bool {
    replacement::count_replacement_work(|work| work.armor_admission_entries += 1);
    let staged = owner
        .staged
        .as_mut()
        .expect("replacement has a staged owner");
    assert_eq!(staged.stage, BatchDeliveryStage::Approving);
    let mut withdrew_held_decision = false;
    for (host, child) in std::mem::take(&mut staged.replacement_destructions) {
        let Some(host_index) = destruction_member_index(staged, host) else {
            continue;
        };
        if staged.members[host_index].state == StagedBatchMemberState::Abandoned {
            continue;
        }
        let ProposedEvent::Destroy {
            object_id,
            source,
            cant_regenerate,
            applied,
        } = child.expected_event
        else {
            unreachable!("armor admits an exact destruction");
        };
        if !state.objects.get(&object_id).is_some_and(|object| {
            object.zone == Zone::Battlefield
                && ObjectIncarnationRef::from_object(object) == child.member
        }) {
            continue;
        }
        if let Some(index) = destruction_member_index(staged, child.member) {
            let member = &mut staged.members[index];
            match member.state {
                StagedBatchMemberState::Unconsulted | StagedBatchMemberState::OuterConsulting => {
                    if !matches!(member.operation, StagedMemberOperation::Destroy(_))
                        || staged.asking == Some(member.identity)
                        || member.approved_outer.is_some()
                    {
                        continue;
                    }
                    member.request.replacement_applied.extend(applied);
                    withdrew_held_decision |= member.held_decision.take().is_some();
                    member.blocked = false;
                    member.pending_outcome = None;
                    member.approved_post_replacement = None;
                    member.state = StagedBatchMemberState::Unconsulted;
                    invalidate_staged_member_approval(member);
                    staged.cursor = staged.cursor.min(index);
                }
                StagedBatchMemberState::InnerConsulting
                | StagedBatchMemberState::Approved
                | StagedBatchMemberState::PreventedWithChild
                | StagedBatchMemberState::Terminal
                | StagedBatchMemberState::Abandoned => {}
            }
        } else {
            let mut request = match source {
                Some(source) => ZoneMoveRequest::effect(object_id, Zone::Graveyard, source),
                None => ZoneMoveRequest::state_based_action(object_id, Zone::Graveyard),
            };
            request.replacement_applied = applied;
            let index = staged.members.len();
            let mut member = new_staged_member(state, index, &request);
            member.expected_origin = Some(Zone::Battlefield);
            member.operation = StagedMemberOperation::Destroy(StagedDestroyOperation {
                source,
                cant_regenerate,
                outer: StagedDestroyOuterApproval::Unapproved,
            });
            staged.members.push(member);
            staged
                .destruction_member_index
                .as_mut()
                .expect("built")
                .insert(child.member, index);
            owner.attempted.push(object_id);
        }
    }
    withdrew_held_decision
}

/// CR 400.6: detached consultation hands child work back to the same owner.
fn consult_staged_replacements(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    events: &mut Vec<GameEvent>,
    consult: impl FnOnce(&mut GameState, &mut Vec<GameEvent>) -> ReplacementResult,
) -> ReplacementResult {
    let outer = state
        .replacement_destructions
        .replace(ReplacementDestructionConsult::default());
    let result = consult(state, events);
    let output =
        std::mem::replace(&mut state.replacement_destructions, outer).expect("lexical output");
    owner
        .staged
        .as_mut()
        .expect("staged")
        .replacement_destructions
        .extend(output.pending);
    result
}

/// Drive the staged lifecycle from its current stage to the next stop. The
/// owner is detached from the resolution stack for this call: delivering while
/// the batch frame were installed would let a delivery child bury it, so the
/// caller parks it only when the run actually pauses.
///
/// `run_start` is where this owner's events begin in `events`: the entry's
/// own start, or the start of the answer or drain that resumed it. Every stop
/// other than `Delivered` parks that segment with [`park_staged_run_events`];
/// a `Delivered` stop leaves it to the caller's settlement.
fn run_staged_batch(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    events: &mut Vec<GameEvent>,
    run_start: usize,
) -> StagedStop {
    let mut run = StagedApprovalRun::default();
    loop {
        let Some(stage) = owner.staged.as_ref().map(|staged| staged.stage) else {
            return StagedStop::Delivered;
        };
        match stage {
            BatchDeliveryStage::Approving => {
                match drive_staged_approval(state, owner, events, &mut run) {
                    StagedConsult::Continue => continue,
                    StagedConsult::Paused => {
                        // A paused batch is a savable state: project the
                        // compatibility view once, at this boundary, instead of
                        // on every member transition.
                        sync_staged_requests(owner);
                        let approval_end = events.len();
                        park_staged_run_events(state, owner, events, run_start, approval_end);
                        return StagedStop::Paused;
                    }
                    StagedConsult::AllConsulted => {
                        begin_staged_arrangement(state, owner);
                        continue;
                    }
                }
            }
            BatchDeliveryStage::Arranging => {
                if publish_next_staged_arrangement(state, owner).is_some() {
                    sync_staged_requests(owner);
                    let approval_end = events.len();
                    park_staged_run_events(state, owner, events, run_start, approval_end);
                    return StagedStop::Arranging;
                }
                continue;
            }
            BatchDeliveryStage::Delivering => {
                let approval_end = events.len();
                let stop = deliver_staged_members(state, owner, events);
                if owner
                    .staged
                    .as_ref()
                    .is_some_and(|staged| staged.stage == BatchDeliveryStage::Approving)
                {
                    continue;
                }
                if stop != StagedStop::Delivered {
                    park_staged_run_events(state, owner, events, run_start, approval_end);
                }
                return stop;
            }
        }
    }
}

/// What one `run_staged_batch` call remembers across its approval steps.
#[derive(Default)]
struct StagedApprovalRun {
    /// The members whose held decision this run consulted again in place
    /// because it no longer stood; see `schedule_staged_decisions`.
    reconsulted: Vec<ObjectIncarnationRef>,
    /// Whether every member's `blocked` flag matches the outstanding decisions
    /// and no member behind the cursor is waiting to be consulted. Both depend
    /// only on the outstanding decisions, so they are recomputed when a
    /// decision is held, published or dropped, and not for every member of the
    /// sweep.
    blocking_settled: bool,
}

/// The index of the staged member a frozen identity names.
fn staged_member_index(
    owner: &PendingBatchDeliveries,
    identity: ObjectIncarnationRef,
) -> Option<usize> {
    owner
        .staged
        .as_ref()?
        .members
        .iter()
        .position(|member| member.identity == identity)
}

/// The index of the member whose decision is published (CR 616.1).
fn staged_asking_index(owner: &PendingBatchDeliveries) -> Option<usize> {
    let asking = owner.staged.as_ref()?.asking?;
    staged_member_index(owner, asking)
}

/// Clear [`StagedBatchDelivery::asking`] when it names this member.
fn release_staged_asking(owner: &mut PendingBatchDeliveries, index: usize) {
    if let Some(staged) = owner.staged.as_mut() {
        if staged
            .members
            .get(index)
            .is_some_and(|member| staged.asking == Some(member.identity))
        {
            staged.asking = None;
        }
    }
}

/// Whether a replacement decision is published and waiting for its answer.
fn staged_decision_is_published(state: &GameState) -> bool {
    state.pending_replacement.is_some() || !matches!(state.waiting_for, WaitingFor::Priority { .. })
}

/// CR 616.1 + CR 101.4: one step of the approval stage. The asking member
/// first finishes its own consultation; then every member is consulted once,
/// in announcement order, and a member whose consultation parks a decision is
/// held while the sweep goes on; finally the scheduler asks the outstanding
/// decisions in APNAP order (CR 101.4), letting one player order their own
/// (CR 101.4c). It asks again after every answer, so a choice that a
/// nonactive player's answer exposes for an earlier seat is asked first
/// (CR 101.4d).
fn drive_staged_approval(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    events: &mut Vec<GameEvent>,
    run: &mut StagedApprovalRun,
) -> StagedConsult {
    if owner
        .staged
        .as_ref()
        .is_some_and(|staged| !staged.replacement_destructions.is_empty())
        && admit_replacement_destructions(state, owner)
    {
        run.blocking_settled = false;
    }
    // The asking member continues only its own consultation: an answered
    // outer Destroy runs its inner move next.
    if let Some(index) = staged_asking_index(owner) {
        if staged_decision_is_published(state) {
            return StagedConsult::Paused;
        }
        run.blocking_settled = false;
        let member = owner.staged.as_ref().expect("asking is staged").members[index].clone();
        if !staged_member_is_live(state, &member) {
            mark_staged_member_preempted(owner, index);
            return StagedConsult::Continue;
        }
        if member.merged_departure.is_some()
            && member.state == StagedBatchMemberState::InnerConsulting
            && member.pending_outcome.is_none()
        {
            // CR 800.4a + CR 616.1: the question was withdrawn without
            // answering. Consult the surviving physical move again; it has
            // no approval to carry into delivery.
            owner.paused_current = None;
            release_staged_asking(owner, index);
            if let Some(member) = owner
                .staged
                .as_mut()
                .and_then(|staged| staged.members.get_mut(index))
            {
                invalidate_staged_member_approval(member);
            }
            set_staged_member_state(owner, index, StagedBatchMemberState::Unconsulted);
            return StagedConsult::Continue;
        }
        if matches!(
            member.request.cause,
            PendingBatchZoneChangeCause::Discard { .. }
        ) && member.state == StagedBatchMemberState::InnerConsulting
            && member.pending_outcome.is_none()
        {
            let point = state.resolution_stack.consult_drain_point();
            let result = consult_staged_member(state, owner, events, index);
            return settle_staged_consult(state, owner, index, result, point);
        }
        if let (
            StagedMemberOperation::Destroy(operation),
            StagedBatchMemberState::InnerConsulting,
            None,
        ) = (member.operation, member.state, &member.pending_outcome)
        {
            let point = state.resolution_stack.consult_drain_point();
            let result = consult_staged_destroy_inner(state, owner, events, member, operation);
            return settle_staged_consult(state, owner, index, result, point);
        }
        release_staged_asking(owner, index);
        return StagedConsult::Continue;
    }
    if !run.blocking_settled {
        refresh_staged_blocking(state, owner);
        let staged = owner.staged.as_ref().expect("approving owner is staged");
        // A member blocked by a decision that has since resolved is consulted
        // now.
        let deferred = staged.members[..staged.cursor.min(staged.members.len())]
            .iter()
            .position(|member| {
                member.state == StagedBatchMemberState::Unconsulted && !member.blocked
            });
        if let Some(index) = deferred {
            let point = state.resolution_stack.consult_drain_point();
            let result = consult_staged_member(state, owner, events, index);
            return settle_staged_consult(state, owner, index, result, point);
        }
        run.blocking_settled = true;
    }
    let staged = owner.staged.as_ref().expect("approving owner is staged");
    let cursor = staged.cursor;
    if let Some(member) = staged.members.get(cursor) {
        if member.state == StagedBatchMemberState::Unconsulted && member.blocked {
            owner.staged.as_mut().expect("staged").cursor = cursor + 1;
            return StagedConsult::Continue;
        }
        let point = state.resolution_stack.consult_drain_point();
        let result = consult_staged_member(state, owner, events, cursor);
        if result == StagedConsult::Paused {
            run.blocking_settled = false;
        }
        return settle_staged_consult(state, owner, cursor, result, point);
    }
    // CR 101.4 + CR 903.9c: component choices exposed by an approved
    // merged departure belong to the same window as the choices already
    // held on ordinary permanents.
    if admit_staged_library_components(state, owner) {
        run.blocking_settled = false;
        return StagedConsult::Continue;
    }
    let scheduled = schedule_staged_decisions(state, owner, events, &mut run.reconsulted);
    if scheduled == StagedConsult::Continue {
        run.blocking_settled = false;
    }
    scheduled
}

/// After one member's consultation: a parked decision is held when it can be
/// restored exactly, so the sweep continues; otherwise it stays published and
/// the member is the asking one.
fn settle_staged_consult(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    index: usize,
    result: StagedConsult,
    point: (crate::types::resolution::ChildStackDepth, Option<usize>),
) -> StagedConsult {
    if result != StagedConsult::Paused {
        return result;
    }
    let kind = match owner
        .staged
        .as_ref()
        .map(|staged| staged.members[index].state)
    {
        Some(StagedBatchMemberState::PreventedWithChild) => ParkedDecisionKind::LiveChild,
        _ => ParkedDecisionKind::Own,
    };
    let held = hold_parked_decision(state, owner, index, point, kind);
    let staged = owner.staged.as_mut().expect("approving owner is staged");
    if staged.cursor == index {
        staged.cursor = index + 1;
    }
    if held {
        release_staged_asking(owner, index);
        StagedConsult::Continue
    } else {
        staged.asking = Some(staged.members[index].identity);
        StagedConsult::Paused
    }
}

/// CR 616.1: detach the decision the replacement pipeline just parked for
/// member `index` (its pending replacement, the member's pause boundary, the
/// consultation's ready drain and the prompt) and hold it on the member.
///
/// Only a park that can be put back exactly is held: a pending replacement
/// whose prompt is a replacement-family prompt, no paused cost or discard
/// carrier, nothing left above the consultation's drain point once its ready
/// drain is taken, and, for a live child, a destruction or move with no drain
/// under its host's prevention. Any other park is left published (returns
/// `false`): it is asked at once, at its member's place in the sweep, ahead of
/// the decisions already held.
fn hold_parked_decision(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    index: usize,
    point: (crate::types::resolution::ChildStackDepth, Option<usize>),
    kind: ParkedDecisionKind,
) -> bool {
    if state.replacement_may_cost_paused
        || state.pending_cost_move_resume.is_some()
        || state.pending_single_discard.is_some()
    {
        return false;
    }
    let Some(pending) = state.pending_replacement.clone() else {
        return false;
    };
    let (chooser, prompt) = match &state.waiting_for {
        WaitingFor::ReplacementChoice { player, .. } => (*player, HeldDecisionPrompt::Replacement),
        waiting @ WaitingFor::EntryControllerChoice { player, .. } => (
            *player,
            HeldDecisionPrompt::Raised(Box::new(waiting.clone())),
        ),
        waiting
            if replacement::pending_entry_named_choice_is_live(state)
                || replacement::pending_entry_payment_is_live(state) =>
        {
            let Some(player) = waiting.acting_player() else {
                return false;
            };
            (
                player,
                HeldDecisionPrompt::Raised(Box::new(waiting.clone())),
            )
        }
        _ => return false,
    };
    let Some(member) = owner
        .staged
        .as_ref()
        .and_then(|staged| staged.members.get(index))
    else {
        return false;
    };
    let live_child = kind == ParkedDecisionKind::LiveChild;
    // CR 702.89a: a live child is held only where the scheduler can finish it
    // without its answer path: a destruction or move parked under its host's
    // prevention (Umbra armor destroying its Aura), which
    // `reconsult_held_decision` delivers through the destruction tail.
    if live_child
        && !(matches!(
            member.state,
            StagedBatchMemberState::PreventedWithChild | StagedBatchMemberState::Abandoned
        ) && matches!(
            pending.proposed,
            ProposedEvent::Destroy { .. } | ProposedEvent::ZoneChange { .. }
        ))
    {
        return false;
    }
    let drain = state
        .resolution_stack
        .retain_consultation_post_replacement(point);
    let residue = state.resolution_stack.capture_child_boundary() != point.0;
    if residue || (live_child && drain.is_some()) {
        if let Some(drain) = drain {
            state.resolution_stack.push_post_replacement(drain);
        }
        return false;
    }
    // A live child's event is another object's; the member's own pause
    // boundary, if any, belonged to its now-prevented or approved event.
    let own_boundary = owner.paused_current.take();
    let decision = HeldReplacementDecision {
        pending,
        chooser,
        prompt,
        boundary: if live_child { None } else { own_boundary },
        drain,
    };
    withdraw_superseded_hold(state, owner, index, &decision);
    let member = &mut owner.staged.as_mut().expect("staged").members[index];
    member.held_decision = Some(Box::new(decision));
    state.pending_replacement = None;
    state.waiting_for = WaitingFor::Priority {
        player: state.active_player,
    };
    true
}

/// Whether a parked decision is the member's own event or a live child parked
/// inside a replacement applied for it (Umbra armor destroying its Aura).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParkedDecisionKind {
    Own,
    LiveChild,
}

/// The object a decision is about: the member's own object, or for a live
/// child the object whose event parked (an Umbra's Aura).
fn decision_subject(pending: &PendingReplacement) -> Option<ObjectId> {
    pending.proposed.affected_object_id()
}

/// A newly held decision of member `index` that is about another member's
/// object (a live child: Umbra armor destroying its Aura, CR 702.89a) replaces
/// that member's own held decision: the member waits for it instead.
fn withdraw_superseded_hold(
    state: &GameState,
    owner: &mut PendingBatchDeliveries,
    index: usize,
    decision: &HeldReplacementDecision,
) {
    let Some(staged) = owner.staged.as_mut() else {
        return;
    };
    let Some(subject) = decision_subject(&decision.pending) else {
        return;
    };
    if staged.members[index].identity.object_id == subject {
        return;
    }
    let Some(object) = state.objects.get(&subject) else {
        return;
    };
    let identity = ObjectIncarnationRef::from_object(object);
    let Some(other) = destruction_member_index(staged, identity) else {
        return;
    };
    let member = &mut staged.members[other];
    if member.identity != identity || member.held_decision.is_none() {
        return;
    }
    member.held_decision = None;
    member.state = StagedBatchMemberState::Unconsulted;
    member.pending_outcome = None;
    member.approved_post_replacement = None;
    member.blocked = true;
    invalidate_staged_member_approval(member);
}

/// CR 616.1: recompute which unconsulted members wait on an outstanding
/// decision (held, or the published one) that is about their own object: a
/// second consultation would ask the same object's question twice. One pass
/// over the outstanding decisions and one over the members.
fn refresh_staged_blocking(state: &GameState, owner: &mut PendingBatchDeliveries) {
    replacement::count_replacement_work(|work| work.blocking_refreshes += 1);
    let asking = staged_asking_index(owner);
    let Some(staged) = owner.staged.as_mut() else {
        return;
    };
    // Each object an outstanding decision is about, with the deciding members.
    let mut deciders: HashMap<ObjectId, Vec<usize>> = HashMap::new();
    let outstanding = staged
        .members
        .iter()
        .enumerate()
        .filter_map(|(index, member)| {
            member
                .held_decision
                .as_ref()
                .map(|decision| (index, &decision.pending))
        })
        .chain(asking.zip(state.pending_replacement.as_ref()));
    for (index, pending) in outstanding {
        if let Some(subject) = decision_subject(pending) {
            deciders.entry(subject).or_default().push(index);
        }
    }
    for (index, member) in staged.members.iter_mut().enumerate() {
        member.blocked = member.state == StagedBatchMemberState::Unconsulted
            && deciders
                .get(&member.identity.object_id)
                .is_some_and(|indices| indices.iter().any(|decider| *decider != index));
    }
}

/// CR 101.4 + CR 616.1: the held decisions to ask next: the APNAP-first
/// chooser, and that player's decisions as (member index, subject). A decision
/// never waits on another: the earlier seat is asked first (CR 101.4), and a
/// player holding several chooses which to make first (CR 101.4c).
fn next_staged_decisions(
    state: &GameState,
    staged: &crate::types::game_state::StagedBatchDelivery,
) -> Option<(PlayerId, Vec<(usize, ObjectId)>)> {
    let apnap = crate::game::players::apnap_order(state);
    let rank = |player: PlayerId| {
        apnap
            .iter()
            .position(|seat| *seat == player)
            .unwrap_or(usize::MAX)
    };
    let chooser = staged
        .members
        .iter()
        .filter_map(|member| member.held_decision.as_ref())
        .map(|decision| decision.chooser)
        .min_by_key(|chooser| rank(*chooser))?;
    Some((chooser, held_decisions_for(staged, chooser)))
}

fn held_decisions_for(staged: &StagedBatchDelivery, chooser: PlayerId) -> Vec<(usize, ObjectId)> {
    staged
        .members
        .iter()
        .enumerate()
        .filter_map(|(index, member)| {
            let decision = member.held_decision.as_deref()?;
            (decision.chooser == chooser).then(|| {
                (
                    index,
                    decision_subject(&decision.pending).unwrap_or(member.identity.object_id),
                )
            })
        })
        .collect()
}

fn staged_discard_replacement_order_candidate(staged: &StagedBatchDelivery) -> bool {
    staged.stage == BatchDeliveryStage::Approving
        && staged.asking.is_none()
        && staged.members.iter().all(|member| {
            matches!(
                member.request.cause,
                PendingBatchZoneChangeCause::Discard { .. }
            )
        })
}

/// CR 805.6 + CR 616.1: the shared team chooses which affected head answers.
fn staged_discard_replacement_order(
    state: &GameState,
    staged: &StagedBatchDelivery,
    first: PlayerId,
) -> Option<WaitingFor> {
    if !super::topology::side_takes_shared_turn(state, first)
        || !staged_discard_replacement_order_candidate(staged)
    {
        return None;
    }
    let mut seats = super::topology::team_members(state, first);
    seats.retain(|seat| {
        staged.members.iter().any(|member| {
            member
                .held_decision
                .as_ref()
                .is_some_and(|decision| decision.chooser == *seat)
        })
    });
    (seats.len() > 1).then(|| super::turns::team_order_prompt(state, first, seats.into_iter()))
}

pub(super) fn staged_discard_replacement_order_pending(state: &GameState) -> bool {
    state
        .active_batch_delivery()
        .and_then(|owner| owner.staged.as_ref())
        .is_some_and(staged_discard_replacement_order_candidate)
}

pub(super) fn choose_staged_discard_replacement_player(
    state: &mut GameState,
    chooser: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Option<WaitingFor> {
    let staged = state.active_batch_delivery()?.staged.as_ref()?;
    let mine = held_decisions_for(staged, chooser);
    match mine.as_slice() {
        [] => None,
        [(_, subject)] => publish_selected_staged_decision(state, *subject, events),
        _ => Some(WaitingFor::ReplacementDecisionOrder {
            player: chooser,
            objects: mine.into_iter().map(|(_, subject)| subject).collect(),
        }),
    }
}

/// CR 101.4 + CR 101.4c + CR 616.1: ask the outstanding decisions. The
/// APNAP-first chooser goes first; a chooser holding two or more decisions
/// chooses which to make first. With nothing outstanding, approval is done.
///
/// A decision that cannot be asked as it was held is settled first by
/// [`reconsult_held_decision`]: one whose event can no longer happen is
/// dropped, and one whose chooser left or whose offer changed is consulted
/// again in place, at most once per member per run (`reconsulted`), so the run
/// ends after at most one further consultation per member whatever that
/// consultation parks.
fn schedule_staged_decisions(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    events: &mut Vec<GameEvent>,
    reconsulted: &mut Vec<ObjectIncarnationRef>,
) -> StagedConsult {
    let staged = owner.staged.as_ref().expect("approving owner is staged");
    // CR 400.7 + CR 800.4a: nobody is asked about an event that cannot happen,
    // and no selection is offered to a player who left.
    let unanswerable = staged.members.iter().position(|member| {
        member.held_decision.as_ref().is_some_and(|decision| {
            held_decision_is_void(state, member)
                || (!crate::game::players::is_alive(state, decision.chooser)
                    && !reconsulted.contains(&member.identity))
        })
    });
    if let Some(index) = unanswerable {
        reconsulted.push(staged.members[index].identity);
        return reconsult_held_decision(state, owner, index, events);
    }
    let Some((chooser, mine)) = next_staged_decisions(state, staged) else {
        return StagedConsult::AllConsulted;
    };
    if let Some(order) = staged_discard_replacement_order(state, staged, chooser) {
        state.waiting_for = order;
        return StagedConsult::Paused;
    }
    if let [(index, _)] = mine.as_slice() {
        let index = *index;
        let member = &staged.members[index];
        let identity = member.identity;
        let decision = member.held_decision.clone().expect("held");
        if !reconsulted.contains(&identity) && !held_decision_stands(state, &decision) {
            reconsulted.push(identity);
            return reconsult_held_decision(state, owner, index, events);
        }
        publish_held_decision(state, owner, index);
    } else {
        state.waiting_for = WaitingFor::ReplacementDecisionOrder {
            player: chooser,
            objects: mine.iter().map(|(_, object)| *object).collect(),
        };
    }
    StagedConsult::Paused
}

/// CR 400.7: the member's frozen incarnation is still the live object.
fn staged_member_is_live(state: &GameState, member: &StagedBatchMember) -> bool {
    state
        .objects
        .get(&member.identity.object_id)
        .map(ObjectIncarnationRef::from_object)
        == Some(member.identity)
}

/// CR 400.7 + CR 800.4a: whether the event of the member's held decision can
/// no longer happen: its event does not survive (its object moved, or a player
/// it needs left), or, for the member's own event, the member's object changed
/// incarnation or the member is already finished. A live child's event is
/// another object's, so its host's object is not checked.
fn held_decision_is_void(state: &GameState, member: &StagedBatchMember) -> bool {
    let Some(decision) = member.held_decision.as_deref() else {
        return false;
    };
    let own = decision.boundary.is_some();
    (own && (matches!(
        member.state,
        StagedBatchMemberState::Terminal | StagedBatchMemberState::Abandoned
    ) || !staged_member_is_live(state, member)))
        || !replacement::replacement_event_survives(state, &decision.pending.proposed)
}

/// CR 616.1 + CR 614.5: whether a held decision still stands: its chooser is
/// in the game, its event can still happen, and what it asks is what the
/// replacement pipeline would ask now. For a choice among replacements that is
/// the candidates and the chooser (`pending_replacement_needs_reconsult`).
///
/// CR 614.12a: a pre-entry prompt was raised for the one replacement whose
/// turn to apply was chosen. It is made as the permanent enters, so it stands
/// only while that replacement would raise the same prompt now: the same
/// eligible opponents, options or payable maximum
/// (`held_entry_prompt_is_current`).
fn held_decision_stands(state: &mut GameState, decision: &HeldReplacementDecision) -> bool {
    if !crate::game::players::is_alive(state, decision.chooser)
        || !replacement::replacement_event_survives(state, &decision.pending.proposed)
    {
        return false;
    }
    match &decision.prompt {
        HeldDecisionPrompt::Replacement => {
            let published = state.pending_replacement.replace(decision.pending.clone());
            let stands =
                !replacement::pending_replacement_needs_reconsult(state, Some(decision.chooser));
            state.pending_replacement = published;
            stands
        }
        HeldDecisionPrompt::Raised(prompt) => {
            replacement::held_entry_prompt_is_current(state, &decision.pending, prompt)
        }
    }
}

/// CR 616.1 + CR 614.5 + CR 800.4a: settle member `index`'s held decision that
/// can no longer be asked as it was held, as the departure's replacement
/// authority settles a published one
/// (`settle_replacement_after_departure_inner`).
///
/// A decision whose event can no longer happen is dropped, even while another
/// decision is published ([`drop_void_held_decision`]). Any other is consulted
/// again in place, from its pending event: the replacements already applied to
/// that event stay applied and are not offered again (CR 614.5), and its pause
/// boundary and ready drain are kept. A choice among replacements is consulted
/// through `reconsult_pending_replacement`; a pre-entry prompt is raised again
/// on its present terms through `reraise_pending_entry_prompt` (CR 614.12a).
/// What the consultation leaves is settled as any consultation's result: a
/// remaining choice is held or published like any other park, and a result is
/// retained for the member.
///
/// While another decision is published, or another member is still finishing
/// its own consultation, the decision waits, still held; it is consulted here
/// when it is next to be asked.
fn reconsult_held_decision(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    index: usize,
    events: &mut Vec<GameEvent>,
) -> StagedConsult {
    let member = &owner
        .staged
        .as_ref()
        .expect("approving owner is staged")
        .members[index];
    let Some(decision) = member.held_decision.as_deref() else {
        return StagedConsult::Continue;
    };
    if held_decision_is_void(state, member) {
        drop_void_held_decision(state, owner, index, events);
        return StagedConsult::Continue;
    }
    if staged_decision_is_published(state) {
        return StagedConsult::Paused;
    }
    // A member still finishing its own consultation (an approved destruction's
    // inner move) goes first; the scheduler comes back to this decision.
    if staged_asking_index(owner).is_some() {
        return StagedConsult::Continue;
    }
    let live_child = decision.boundary.is_none();
    let boundary_event = decision.pending.delivery_boundary_event().clone();
    let point = state.resolution_stack.consult_drain_point();
    let (_, prompt) = restore_held_decision(state, owner, index);
    let child_destroy_provenance = state
        .pending_replacement
        .as_ref()
        .and_then(|pending| pending.destroy_provenance);
    let result = consult_staged_replacements(state, owner, events, |state, events| match prompt {
        HeldDecisionPrompt::Replacement => {
            replacement::count_replacement_work(|work| work.staged_held_reconsults += 1);
            replacement::reconsult_pending_replacement(state, events)
        }
        HeldDecisionPrompt::Raised(_) => {
            replacement::count_replacement_work(|work| work.staged_held_reconsults += 1);
            replacement::reraise_pending_entry_prompt(state, events)
        }
    });
    if live_child {
        // CR 702.89a: the replacement that ordered the child was applied when
        // it was chosen, so the host is not consulted again. A child with no
        // choice left is delivered by the destruction tail the replacement
        // itself uses when nothing parks.
        match result {
            ReplacementResult::NeedsChoice(player) => {
                if let (Some(provenance), Some(pending)) =
                    (child_destroy_provenance, state.pending_replacement.as_mut())
                {
                    if pending.proposed.affected_object_id() == Some(provenance.object_id) {
                        pending.destroy_provenance = Some(provenance);
                    }
                }
                state.waiting_for = replacement::replacement_choice_waiting_for(player, state);
            }
            ReplacementResult::Execute(event) => {
                let completed = crate::game::effects::destroy::apply_destroy_after_replacement(
                    state, event, events,
                );
                if let Some(provenance) = child_destroy_provenance {
                    // CR 701.8a: the nested move's terminal owes exactly one report.
                    if completed {
                        events.push(GameEvent::CreatureDestroyed {
                            object_id: provenance.object_id,
                            source_id: provenance.source_id,
                        });
                    } else if let Some(pending) = state.pending_replacement.as_mut() {
                        pending.destroy_provenance = Some(provenance);
                    } else {
                        events.push(GameEvent::CreatureDestroyed {
                            object_id: provenance.object_id,
                            source_id: provenance.source_id,
                        });
                    }
                }
            }
            ReplacementResult::Prevented => {
                if let Some(provenance) = child_destroy_provenance {
                    events.push(GameEvent::CreatureDestroyed {
                        object_id: provenance.object_id,
                        source_id: provenance.source_id,
                    });
                }
            }
        }
        if staged_decision_is_published(state) {
            if hold_parked_decision(state, owner, index, point, ParkedDecisionKind::LiveChild) {
                release_staged_asking(owner, index);
                return StagedConsult::Continue;
            }
            return StagedConsult::Paused;
        }
        settle_live_child_host(state, owner, index, events);
        return StagedConsult::Continue;
    }
    let outcome = match result {
        ReplacementResult::NeedsChoice(player) => {
            // CR 616.1f: the same event parked again keeps its owner's
            // boundary, as an answer's re-park does. A staged consultation
            // parks with no other delivery context to carry forward.
            if let Some(pending) = state.pending_replacement.as_mut() {
                pending.inherit_delivery_boundary(&boundary_event);
            }
            state.waiting_for = replacement::replacement_choice_waiting_for(player, state);
            return settle_staged_consult(state, owner, index, StagedConsult::Paused, point);
        }
        ReplacementResult::Execute(event) => StagedMemberOutcome::Approved(event),
        ReplacementResult::Prevented => StagedMemberOutcome::Prevented,
    };
    // CR 616.1: an approved consultation's ready drain belongs to its member.
    let mut retained = if matches!(outcome, StagedMemberOutcome::Approved(_)) {
        state
            .resolution_stack
            .retain_consultation_post_replacement(point)
    } else {
        None
    };
    if retain_asking_member_outcome(state, owner, index, outcome, &mut retained, events) {
        return StagedConsult::Continue;
    }
    if let Some(drain) = retained {
        state.resolution_stack.push_post_replacement(drain);
    }
    StagedConsult::Paused
}

/// CR 400.7 + CR 800.4a: drop member `index`'s held decision whose event can
/// no longer happen. This is cancellation, not replacement prevention, as when
/// a published decision's event is abandoned (`finish_abandoned_replacement`):
/// a member whose own object moved is retired with no occurrence, one whose
/// object is still there but whose move needs a player who left stays where it
/// is, and a live child's host keeps the prevention that ordered the child.
fn drop_void_held_decision(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    index: usize,
    events: &mut Vec<GameEvent>,
) {
    let member = &mut owner.staged.as_mut().expect("staged").members[index];
    let Some(decision) = member.held_decision.take() else {
        return;
    };
    if decision.boundary.is_none() {
        settle_live_child_host(state, owner, index, events);
        return;
    }
    if matches!(
        member.state,
        StagedBatchMemberState::Terminal | StagedBatchMemberState::Abandoned
    ) {
        return;
    }
    if !staged_member_is_live(state, member) {
        mark_staged_member_preempted(owner, index);
        return;
    }
    // The published member's own boundary is not this member's to clear.
    let published_boundary = owner.paused_current.take();
    mark_staged_member_terminal(state, owner, index, ZoneMoveCompletion::Remained, events);
    owner.paused_current = published_boundary;
}

/// CR 702.89a + CR 800.4a: the host of a live child that needs no further
/// answer. An abandoned host keeps its abandonment; any other host's
/// prevention is its terminal, as when a published child is settled.
fn settle_live_child_host(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    index: usize,
    events: &mut Vec<GameEvent>,
) {
    release_staged_asking(owner, index);
    if owner.staged.as_ref().expect("staged").members[index].state
        == StagedBatchMemberState::Abandoned
    {
        return;
    }
    // The published member's own boundary is not this member's to clear.
    let published_boundary = owner.paused_current.take();
    mark_staged_member_terminal(state, owner, index, ZoneMoveCompletion::Prevented, events);
    owner.paused_current = published_boundary;
}

/// Put back what the replacement pipeline left for member `index`'s held
/// decision (its pending replacement, the member's pause boundary and the
/// consultation's ready drain) and make it the asking member. Returns the
/// chooser and how the prompt is restored.
fn restore_held_decision(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    index: usize,
) -> (PlayerId, HeldDecisionPrompt) {
    let staged = owner.staged.as_mut().expect("approving owner is staged");
    let member = &mut staged.members[index];
    let decision = *member
        .held_decision
        .take()
        .expect("only a held decision is restored");
    staged.asking = Some(member.identity);
    state.pending_replacement = Some(decision.pending);
    owner.paused_current = decision.boundary;
    if let Some(drain) = decision.drain {
        state.resolution_stack.push_post_replacement(drain);
    }
    (decision.chooser, decision.prompt)
}

/// Publish member `index`'s held decision: put back exactly what the
/// replacement pipeline left, and make it the asking member.
fn publish_held_decision(state: &mut GameState, owner: &mut PendingBatchDeliveries, index: usize) {
    let (chooser, prompt) = restore_held_decision(state, owner, index);
    state.waiting_for = match prompt {
        HeldDecisionPrompt::Replacement => {
            replacement::replacement_choice_waiting_for(chooser, state)
        }
        HeldDecisionPrompt::Raised(waiting) => *waiting,
    };
}

/// CR 101.4d + CR 616.1: an answer to the asking member's decision left its
/// event needing a further choice (a re-park, such as Progenitus's redirect
/// exposing its owner's CR 903.9b choice). Hold that choice like any other and
/// ask again in APNAP order. Returns how the population continued, or `None`
/// when the choice cannot be held and stays published as the pipeline left it.
pub(crate) fn hold_answer_repark(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    run_start: usize,
) -> Option<StagedConsultationHandback> {
    let group = state
        .active_batch_delivery()
        .or_else(|| {
            state
                .resolution_stack
                .batch_delivery_below_ready_post_replacement()
        })
        .filter(|batch| {
            batch.staged.as_ref().is_some_and(|staged| {
                staged.stage == BatchDeliveryStage::Approving && staged.asking.is_some()
            })
        })?
        .logical_zone_change_group
        .logical_group_id;
    let drain = state
        .resolution_stack
        .take_ready_post_replacement_above_batch(group);
    let Some(mut owner) = state
        .resolution_stack
        .take_active_batch_delivery()
        .ok()
        .flatten()
    else {
        if let Some(drain) = drain {
            state.resolution_stack.push_post_replacement(drain);
        }
        return None;
    };
    let boundary = state.resolution_stack.capture_child_boundary();
    let restore =
        |state: &mut GameState,
         owner: PendingBatchDeliveries,
         drain: Option<crate::types::game_state::PostReplacementDrainStack>| {
            state.repark_batch_owner_below_children(owner, boundary);
            if let Some(drain) = drain {
                state.resolution_stack.push_post_replacement(drain);
            }
        };
    let Some(index) = staged_asking_index(&owner) else {
        restore(state, owner, drain);
        return None;
    };
    let kind = if owner.paused_current.is_some() {
        ParkedDecisionKind::Own
    } else {
        ParkedDecisionKind::LiveChild
    };
    let point = state.resolution_stack.consult_drain_point();
    if !hold_parked_decision(state, &mut owner, index, point, kind) {
        restore(state, owner, drain);
        return None;
    }
    if let Some(drain) = drain {
        let decision = owner.staged.as_mut().expect("staged").members[index]
            .held_decision
            .as_mut()
            .expect("just held");
        match decision.drain.as_mut() {
            Some(existing) => existing.append_retained(drain),
            None => decision.drain = Some(drain),
        }
    }
    release_staged_asking(&mut owner, index);
    Some(continue_staged_batch_after_answer(
        state, owner, events, run_start, boundary,
    ))
}

fn matches_physical_merge_proposal(event: &ProposedEvent, member: &StagedBatchMember) -> bool {
    matches!(
        event,
        ProposedEvent::ZoneChange {
            object_id,
            from: Zone::Battlefield,
            merged_departure: Some(departure),
            ..
        } if *object_id == member.identity.object_id && Some(*departure) == member.merged_departure
    )
}

/// CR 730.3c: only the exact staged consultation may carry a merge departure.
/// A serial component move uses the successor stamped on the split card.
fn validate_published_merge_proposal(state: &GameState) -> Result<(), String> {
    let Some(pending) = &state.pending_replacement else {
        return Ok(());
    };
    if !pending.carries_merge_departure() {
        return Ok(());
    }
    let boundary = pending.delivery_boundary_event();
    let member = boundary
        .affected_object_id()
        .and_then(|id| state.objects.get(&id))
        .and_then(|object| {
            parked_staged_approval_member(
                state,
                ObjectIncarnationRef::from_object(object),
                boundary,
            )
        })
        .map(|(_, member)| member);
    if member.is_some_and(|member| {
        matches_physical_merge_proposal(boundary, member)
            && matches_physical_merge_proposal(&pending.proposed, member)
    }) {
        Ok(())
    } else {
        Err("a physical merge proposal has no staged approval matching its exact pause".into())
    }
}

/// Checked restore of the replacement-choice scheduler (CR 616.1 + CR 101.4):
/// every held decision has a chooser in seat range and a present subject that
/// no other held decision is about, its pause boundary is the event its
/// replacement parked on, an as-enters prompt is still live for its pending
/// replacement, the asking member has a published decision, held decisions
/// are outstanding only while something is asked, every blocked
/// member waits on an outstanding decision, and a selection prompt offers
/// exactly its APNAP-first chooser's held decisions.
///
/// CR 800.4a: a held decision whose chooser left the game waits only behind a
/// published decision, never behind a selection; it is consulted again before
/// it is asked ([`reconsult_held_decision`]). A held pre-entry prompt likewise
/// states the terms it was raised on until it is next to be asked
/// (CR 614.12a).
pub(crate) fn validate_restored_staged_scheduler(state: &GameState) -> Result<(), String> {
    validate_published_merge_proposal(state)?;
    // Staged owners are validated at every wire version, including legacy payloads
    // that already contain the new owner. Carrier-free legacy interruptions are
    // handled at the versioned resolution boundary instead.
    if state.pending_cleanup_discards.is_some()
        || state.resolution_stack.staged_batch_owners().any(|owner| {
            owner.staged.as_ref().is_some_and(|staged| {
                staged.members.iter().any(|member| {
                    matches!(
                        member.request.cause,
                        PendingBatchZoneChangeCause::Discard { source: None, .. }
                    )
                })
            })
        })
    {
        super::turns::validate_cleanup_ownership(state)?;
    }
    let published = staged_decision_is_published(state);
    for owner in state.resolution_stack.staged_batch_owners() {
        let Some(staged) = owner.staged.as_ref() else {
            continue;
        };
        if staged.asking.is_some() && !published {
            return Err("the asking staged member has no published decision".to_string());
        }
        // A selection names a decision by its subject, so subjects are unique.
        let mut subjects = HashSet::new();
        for member in &staged.members {
            // CR 701.9a: a live selected hand occurrence belongs to its
            // snapshotted owner, not merely to a zone named Hand.
            if matches!(
                member.request.cause,
                PendingBatchZoneChangeCause::Discard { .. }
            ) && staged_member_is_live(state, member)
                && state
                    .objects
                    .get(&member.identity.object_id)
                    .is_some_and(|object| object.owner != member.owner)
            {
                return Err("a staged discard member names another owner".into());
            }
            if member.request.cause == PendingBatchZoneChangeCause::MergedComponentRouting
                && member.merged_departure.is_none()
                && state
                    .objects
                    .get(&member.identity.object_id)
                    .is_some_and(|card| {
                        ObjectIncarnationRef::from_object(card) == member.identity
                            && card.zone == Zone::Battlefield
                            && (!card.merged_components.is_empty()
                                || (!state.battlefield.contains(&card.id)
                                    && card.split_from_merge_survivor.is_none()))
                    })
            {
                // Older batches already detached their piles and stamped the
                // absorbed cards. A still-merged card needs the exact plan.
                return Err("a staged physical move is missing its merge departure".into());
            }
            if let Some(departure) = member.merged_departure {
                let names_survivor = owner.component_delivery_parent.as_ref().map_or_else(
                    || {
                        owner
                            .logical_zone_change_group
                            .announced_members()
                            .contains(&departure)
                    },
                    |parent| parent.member == departure,
                );
                if !names_survivor {
                    return Err("a physical move has no matching announced merge departure".into());
                }
                if staged.stage != BatchDeliveryStage::Delivering
                    && member.state != StagedBatchMemberState::Abandoned
                    && staged_member_is_live(state, member)
                    && !state
                        .objects
                        .get(&departure.object_id)
                        .is_some_and(|permanent| {
                            ObjectIncarnationRef::from_object(permanent) == departure
                                && permanent.zone == Zone::Battlefield
                                && permanent
                                    .merged_components
                                    .contains(&member.identity.object_id)
                        })
                {
                    return Err(
                        "a physical move does not belong to the live merged permanent".into(),
                    );
                }
            }
            if let Some(paused) = &owner.paused_current {
                if paused.member == member.identity
                    && (member.merged_departure.is_some()
                        || matches!(
                            paused.expected_event,
                            ProposedEvent::ZoneChange {
                                merged_departure: Some(_),
                                ..
                            }
                        ))
                    && !matches_physical_merge_proposal(&paused.expected_event, member)
                {
                    return Err("a parked component choice names another merge departure".into());
                }
            }
            let Some(decision) = &member.held_decision else {
                continue;
            };
            if (decision.pending.carries_merge_departure()
                || (decision.boundary.is_some() && member.merged_departure.is_some()))
                && !decision.boundary.as_ref().is_some_and(|boundary| {
                    matches_physical_merge_proposal(&boundary.expected_event, member)
                        && matches_physical_merge_proposal(&decision.pending.proposed, member)
                })
            {
                return Err(
                    "a held merge proposal has no staged approval matching its exact pause".into(),
                );
            }
            if !subjects
                .insert(decision_subject(&decision.pending).unwrap_or(member.identity.object_id))
            {
                return Err("two held staged decisions are about the same object".to_string());
            }
            // The held replacement answers to its own pause boundary, the key
            // its answer is handed back to the member on.
            if decision
                .boundary
                .as_ref()
                .is_some_and(|boundary| !decision.pending.parks_delivery(&boundary.expected_event))
            {
                return Err(
                    "a held staged decision's boundary is not its replacement's".to_string()
                );
            }
            if decision.chooser.0 as usize >= state.players.len()
                || (!published && !crate::game::players::is_alive(state, decision.chooser))
            {
                return Err("a held staged decision's chooser is not in the game".to_string());
            }
            if decision_subject(&decision.pending)
                .is_some_and(|subject| !state.objects.contains_key(&subject))
            {
                return Err("a held staged decision is about an object that is gone".to_string());
            }
            if let HeldDecisionPrompt::Raised(prompt) = &decision.prompt {
                if prompt.acting_player() != Some(decision.chooser) {
                    return Err("a held staged prompt is not its chooser's".to_string());
                }
                if !matches!(**prompt, WaitingFor::EntryControllerChoice { .. }) {
                    let mut probe = state.clone();
                    probe.pending_replacement = Some(decision.pending.clone());
                    probe.waiting_for = (**prompt).clone();
                    if !replacement::pending_entry_named_choice_is_live(&probe)
                        && !replacement::pending_entry_payment_is_live(&probe)
                    {
                        return Err(
                            "a held as-enters prompt is not live for its replacement".to_string()
                        );
                    }
                }
            }
        }
        if !subjects.is_empty() && !published {
            return Err("held staged decisions are outstanding and none is asked".to_string());
        }
        let mut recomputed = owner.clone();
        refresh_staged_blocking(state, &mut recomputed);
        let blocked_now: Vec<bool> = recomputed
            .staged
            .as_ref()
            .map(|staged| staged.members.iter().map(|member| member.blocked).collect())
            .unwrap_or_default();
        if staged
            .members
            .iter()
            .zip(&blocked_now)
            .any(|(member, blocked)| member.blocked && !blocked)
        {
            return Err("a blocked staged member waits on no outstanding decision".to_string());
        }
    }
    if staged_discard_replacement_order_pending(state)
        && (matches!(
            state.waiting_for,
            WaitingFor::NamedChoice {
                choice_type: crate::types::ability::ChoiceType::Player { .. },
                source: None,
                ..
            }
        ) || (state
            .pending_cleanup_discards
            .as_ref()
            .is_some_and(|batch| batch.choices.is_empty())
            && !matches!(
                state.waiting_for,
                WaitingFor::ReplacementDecisionOrder { .. }
            )))
    {
        let expected = state
            .active_batch_delivery()
            .and_then(|owner| owner.staged.as_ref())
            .and_then(|staged| {
                let (first, _) = next_staged_decisions(state, staged)?;
                staged_discard_replacement_order(state, staged, first)
            });
        if expected.as_ref() != Some(&state.waiting_for) {
            return Err("the discard team order does not offer the outstanding heads".into());
        }
    }
    if let WaitingFor::ReplacementDecisionOrder { player, objects } = &state.waiting_for {
        let owner = state
            .resolution_stack
            .staged_batch_owners()
            .last()
            .ok_or_else(|| "a replacement decision order has no staged batch".to_string())?;
        let staged = owner.staged.as_ref().expect("staged owner");
        if staged.asking.is_some() {
            return Err(
                "a replacement decision order is open while a decision is asked".to_string(),
            );
        }
        // CR 800.4a: a selection is raised only once no held decision is a
        // departed player's.
        if staged.members.iter().any(|member| {
            member
                .held_decision
                .as_ref()
                .is_some_and(|decision| !crate::game::players::is_alive(state, decision.chooser))
        }) {
            return Err("a held staged decision's chooser is not in the game".to_string());
        }
        let eligible = next_staged_decisions(state, staged).is_some_and(|(first, _)| {
            first == *player || matches!(staged_discard_replacement_order(state, staged, first),
                Some(WaitingFor::NamedChoice { options, .. }) if options.contains(&player.0.to_string()))
        });
        let mine = held_decisions_for(staged, *player);
        if !eligible || mine.len() < 2 || !mine.iter().map(|(_, id)| id).eq(objects) {
            return Err(
                "a replacement decision order does not offer its first chooser's decisions"
                    .to_string(),
            );
        }
    }
    Ok(())
}

/// CR 101.4c: `player` chose which of their held decisions to make first.
/// Publishes it on the active staged owner and returns the prompt.
pub(crate) fn publish_selected_staged_decision(
    state: &mut GameState,
    object: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Option<WaitingFor> {
    let index = state.active_batch_delivery().and_then(|owner| {
        owner.staged.as_ref()?.members.iter().position(|member| {
            member.held_decision.as_ref().is_some_and(|decision| {
                decision_subject(&decision.pending).unwrap_or(member.identity.object_id) == object
            })
        })
    })?;
    let mut owner = state
        .resolution_stack
        .take_active_batch_delivery()
        .ok()
        .flatten()?;
    let boundary = state.resolution_stack.capture_child_boundary();
    state.waiting_for = WaitingFor::Priority {
        player: state.active_player,
    };
    let decision = owner.staged.as_ref().expect("staged").members[index]
        .held_decision
        .clone()
        .expect("held");
    if !held_decision_stands(state, &decision) {
        // The chosen decision changed since it was held: consult it again in
        // place. CR 101.4c: what is left of it for the same player is the
        // decision they chose to make first, so it is asked now; anything else
        // is asked in order.
        let run_start = events.len();
        let reconsulted = reconsult_held_decision(state, &mut owner, index, events);
        let still_theirs = reconsulted == StagedConsult::Continue
            && owner.staged.as_ref().expect("staged").members[index]
                .held_decision
                .as_ref()
                .is_some_and(|held| held.chooser == decision.chooser);
        if still_theirs {
            let approval_end = events.len();
            park_staged_run_events(state, &mut owner, events, run_start, approval_end);
            publish_held_decision(state, &mut owner, index);
            sync_staged_requests(&mut owner);
            state.repark_batch_owner_below_children(owner, boundary);
            return Some(state.waiting_for.clone());
        }
        return Some(
            match continue_staged_batch_after_answer(state, owner, events, run_start, boundary) {
                StagedConsultationHandback::Parked(waiting) => *waiting,
                StagedConsultationHandback::Settled | StagedConsultationHandback::NotOwned => {
                    state.waiting_for.clone()
                }
            },
        );
    }
    publish_held_decision(state, &mut owner, index);
    sync_staged_requests(&mut owner);
    state.repark_batch_owner_below_children(owner, boundary);
    Some(state.waiting_for.clone())
}

/// CR 400.7: the frozen identity and the producer's origin
/// snapshot both still describe the live object, so a replacement may be
/// offered for this member.
fn staged_member_is_consultable(
    state: &GameState,
    member: &crate::types::game_state::StagedBatchMember,
) -> bool {
    let live_identity = state
        .objects
        .get(&member.identity.object_id)
        .map(crate::types::identifiers::ObjectIncarnationRef::from_object);
    if live_identity != Some(member.identity) {
        return false;
    }
    !crate::game::effects::change_zone::zone_move_member_cannot_move(
        state,
        member.identity.object_id,
        member.expected_origin,
    )
}

/// CR 400.7: retire a staged member whose object left before the
/// batch consulted it. The member is never consulted or delivered. Its
/// battlefield slot, if it has one, is finalized at settlement from the actual
/// occurrences: an earlier member's replacement may have moved it inside this
/// same logical action (CR 702.89a: an Umbra's armor destroys the Aura), and an
/// off-battlefield member has no battlefield slot at all.
fn mark_staged_member_preempted(owner: &mut PendingBatchDeliveries, index: usize) {
    release_staged_asking(owner, index);
    let Some(staged) = owner.staged.as_mut() else {
        return;
    };
    let Some(member) = staged.members.get_mut(index) else {
        return;
    };
    member.state = StagedBatchMemberState::Abandoned;
    member.approved_event = None;
    member.pending_outcome = None;
    member.terminal = None;
    member.approved_post_replacement = None;
    invalidate_staged_member_approval(member);
}

/// CR 616.1: consult one member through the replacement pipeline. Approval
/// never delivers: an `Execute` result is retained as the exact final event. A
/// `NeedsChoice` parks the exact boundary; [`drive_staged_approval`] then holds
/// that decision so the sweep can go on, or publishes it.
fn consult_staged_member(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    events: &mut Vec<GameEvent>,
    index: usize,
) -> StagedConsult {
    let Some(member) = owner
        .staged
        .as_ref()
        .and_then(|staged| staged.members.get(index))
        .cloned()
    else {
        return StagedConsult::AllConsulted;
    };
    // CR 400.7: a later member that changed zone or incarnation
    // while an earlier chooser was answering cannot undergo this move. The
    // ordinary path refuses it before proposing; a staged member must not open
    // a replacement for it either, even though delivery re-checks the frozen
    // identity.
    if member.state == StagedBatchMemberState::Unconsulted
        && !staged_member_is_consultable(state, &member)
    {
        // CR 400.7: the object left the battlefield or changed
        // incarnation before this batch asked it. That is terminal for the
        // original logical action with no occurrence and no post-event source
        // authority — not a `Remained`, which asserts the object is still there.
        mark_staged_member_preempted(owner, member.announcement_index as usize);
        return StagedConsult::Continue;
    }
    let destroy_operation = match member.operation {
        StagedMemberOperation::Destroy(operation) => Some(operation),
        StagedMemberOperation::ZoneMove => None,
    };
    match (destroy_operation, member.state) {
        (_, StagedBatchMemberState::Terminal | StagedBatchMemberState::Abandoned) => {
            // A later member may have left while an earlier chooser was
            // answering (an ordinary zone change, or its owner leaving the game
            // under CR 800.4a). Its frozen slot is finished, not a live pause.
            advance_staged_cursor(owner, member.announcement_index as usize);
            return StagedConsult::Continue;
        }
        (Some(operation), StagedBatchMemberState::Unconsulted) => {
            return consult_staged_destroy_outer(state, owner, events, member, operation);
        }
        (Some(operation), StagedBatchMemberState::InnerConsulting) => {
            return consult_staged_destroy_inner(state, owner, events, member, operation);
        }
        (_, StagedBatchMemberState::Unconsulted) => {}
        (None, StagedBatchMemberState::InnerConsulting)
            if matches!(
                member.request.cause,
                PendingBatchZoneChangeCause::Discard { .. }
            ) => {}
        (
            _,
            StagedBatchMemberState::Approved
            | StagedBatchMemberState::OuterConsulting
            | StagedBatchMemberState::InnerConsulting
            | StagedBatchMemberState::PreventedWithChild,
        ) => {
            // A member still consulting has a live child; the drain finalizes it.
            return StagedConsult::Paused;
        }
    }
    let request = ZoneMoveRequest::from_pending(member.request.clone());
    let Some(object) = state.objects.get(&request.object_id) else {
        mark_staged_member_terminal(
            state,
            owner,
            member.announcement_index as usize,
            ZoneMoveCompletion::Remained,
            events,
        );
        return StagedConsult::Continue;
    };
    if zone_move_is_primitive_noop(state, object, request.to) {
        mark_staged_member_terminal(
            state,
            owner,
            member.announcement_index as usize,
            ZoneMoveCompletion::Remained,
            events,
        );
        return StagedConsult::Continue;
    }
    // CR 701.20b + CR 701.20d: a library card put into its own library is reordered, not
    // moved: no proposal, no replacement consult (the same authority the legacy mover uses).
    if object.zone == Zone::Library && request.to == Zone::Library {
        let identity = ObjectIncarnationRef::from_object(object);
        let completion = library_to_library_completion(
            state,
            request.object_id,
            identity,
            request.placement.as_ref(),
            events,
        );
        mark_staged_member_terminal(
            state,
            owner,
            member.announcement_index as usize,
            completion,
            events,
        );
        return StagedConsult::Continue;
    }
    // CR 614.4 + CR 614.12: the entrant is consulted against the whole entry event's members.
    let Some(mut prepared) = prepared_batch_member_event(
        state,
        &request,
        owner.logical_zone_change_group.announced_members(),
    ) else {
        mark_staged_member_terminal(
            state,
            owner,
            member.announcement_index as usize,
            ZoneMoveCompletion::Remained,
            events,
        );
        return StagedConsult::Continue;
    };
    if let ProposedEvent::ZoneChange {
        merged_departure, ..
    } = &mut prepared.proposed
    {
        *merged_departure = member.merged_departure;
    }
    let cursor = member.announcement_index as usize;
    if let (
        PendingBatchZoneChangeCause::Discard {
            source,
            source_controller,
        },
        StagedBatchMemberState::Unconsulted,
    ) = (&member.request.cause, member.state)
    {
        // CR 514.1 + CR 701.9a + CR 616.1g: consult the containing discard first.
        prepared.proposed = ProposedEvent::Discard {
            player_id: member.owner,
            object_id: member.identity.object_id,
            source_id: *source,
            source_controller: *source_controller,
            caused_by_effect: source.is_some(),
            discard_frame: None,
            applied: HashSet::new(),
        };
        set_staged_member_state(owner, cursor, StagedBatchMemberState::OuterConsulting);
    } else {
        set_staged_member_state(owner, cursor, StagedBatchMemberState::InnerConsulting);
        if matches!(
            member.request.cause,
            PendingBatchZoneChangeCause::Discard { source: None, .. }
        ) {
            if let ProposedEvent::ZoneChange { cause, .. } = &mut prepared.proposed {
                *cause = None;
            }
        }
    }
    let drain_point = state.resolution_stack.consult_drain_point();
    replacement::count_replacement_work(|work| work.staged_zone_move_consults += 1);
    let result = replacement::replace_event(state, prepared.proposed.clone(), events);
    match result {
        ReplacementResult::Execute(event) => {
            retain_member_drain(state, owner, cursor, drain_point);
            if let ProposedEvent::Discard { applied, .. } = event {
                let member = &mut owner.staged.as_mut().expect("staged").members[cursor];
                member.request.replacement_applied = applied;
                member.state = StagedBatchMemberState::InnerConsulting;
                return consult_staged_member(state, owner, events, cursor);
            }
            record_staged_member_approval(owner, cursor, event);
            StagedConsult::Continue
        }
        ReplacementResult::Prevented => {
            let live_child = state.pending_replacement.is_some()
                || !matches!(
                    state.waiting_for,
                    WaitingFor::Priority { .. } | WaitingFor::ReplacementChoice { .. }
                );
            if live_child {
                if let Some(member) = owner
                    .staged
                    .as_mut()
                    .and_then(|staged| staged.members.get_mut(cursor))
                {
                    member.state = StagedBatchMemberState::PreventedWithChild;
                    member.pending_outcome = Some(StagedMemberOutcome::Prevented);
                }
                return StagedConsult::Paused;
            }
            mark_staged_member_terminal(
                state,
                owner,
                cursor,
                ZoneMoveCompletion::Prevented,
                events,
            );
            StagedConsult::Continue
        }
        ReplacementResult::NeedsChoice(player) => {
            // The authoritative boundary is the one the replacement parked, not
            // a re-derived copy: an answered pre-entry choice or CR 616.1f
            // re-park may have left a modified proposal on the record.
            let boundary = state
                .pending_zone_change_delivery_from_replacement()
                .filter(|parked| parked.member == member.identity)
                .unwrap_or_else(|| {
                    PendingZoneChangeDelivery::new(member.identity, prepared.proposed.clone())
                });
            owner.paused_current = Some(boundary);
            state.waiting_for = replacement::replacement_choice_waiting_for(player, state);
            StagedConsult::Paused
        }
    }
}

/// CR 701.8a + CR 614.5: retain the exact outer event and its applied set.
fn approve_staged_destroy_outer(
    owner: &mut PendingBatchDeliveries,
    cursor: usize,
    approved: ProposedEvent,
) {
    let member = owner
        .staged
        .as_mut()
        .and_then(|staged| staged.members.get_mut(cursor))
        .expect("outer approval retains its staged member");
    record_staged_destroy_outer_approval(member, approved);
}

/// CR 701.8a + CR 614.5: single writer shared by consult and approved admission.
fn record_staged_destroy_outer_approval(member: &mut StagedBatchMember, approved: ProposedEvent) {
    let StagedMemberOperation::Destroy(operation) = member.operation else {
        panic!("only a Destroy member can approve its outer event");
    };
    member.operation = StagedMemberOperation::Destroy(StagedDestroyOperation {
        outer: StagedDestroyOuterApproval::Approved,
        ..operation
    });
    member.approved_outer = Some(approved);
}

/// CR 701.8a + CR 614.5: withdraw outer approval without losing inherited Ready work.
fn invalidate_staged_member_approval(member: &mut StagedBatchMember) {
    member.approved_outer = None;
    if let StagedMemberOperation::Destroy(operation) = member.operation {
        member.operation = StagedMemberOperation::Destroy(StagedDestroyOperation {
            outer: StagedDestroyOuterApproval::Unapproved,
            ..operation
        });
    }
}

/// CR 701.8a + CR 616.1: stage one Destroy member's outer event. The four
/// pre-proposal guards are re-applied here, before the outer `Destroy` reaches
/// the replacement pipeline.
fn consult_staged_destroy_outer(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    events: &mut Vec<GameEvent>,
    member: StagedBatchMember,
    operation: StagedDestroyOperation,
) -> StagedConsult {
    let cursor = member.announcement_index as usize;
    let object_id = member.identity.object_id;
    let Some(object) = state.objects.get(&object_id) else {
        mark_staged_member_terminal(state, owner, cursor, ZoneMoveCompletion::Remained, events);
        return StagedConsult::Continue;
    };
    if object.is_emblem
        || object.zone != Zone::Battlefield
        || object.has_keyword(&crate::types::keywords::Keyword::Indestructible)
    {
        mark_staged_member_terminal(state, owner, cursor, ZoneMoveCompletion::Remained, events);
        return StagedConsult::Continue;
    }
    let proposed = ProposedEvent::Destroy {
        object_id,
        source: operation.source,
        cant_regenerate: operation.cant_regenerate,
        applied: member.request.replacement_applied.clone(),
    };
    set_staged_member_state(owner, cursor, StagedBatchMemberState::OuterConsulting);
    let drain_point = state.resolution_stack.consult_drain_point();
    let result = consult_staged_replacements(state, owner, events, |state, events| {
        replacement::count_replacement_work(|work| work.staged_outer_consults += 1);
        replacement::replace_event(state, proposed.clone(), events)
    });
    match result {
        ReplacementResult::Execute(event) => {
            if matches!(event, ProposedEvent::Destroy { .. }) {
                retain_member_drain(state, owner, cursor, drain_point);
                approve_staged_destroy_outer(owner, cursor, event);
                set_staged_member_state(owner, cursor, StagedBatchMemberState::InnerConsulting);
                let member = owner
                    .staged
                    .as_ref()
                    .and_then(|staged| staged.members.get(cursor))
                    .cloned()
                    .expect("outer-approved Destroy member is still staged");
                consult_staged_destroy_inner(state, owner, events, member, operation)
            } else {
                // CR 614.6: the outer Destroy replacement redirected directly
                // to a zone change; it is the final event.
                record_staged_member_approval(owner, cursor, event);
                StagedConsult::Continue
            }
        }
        ReplacementResult::Prevented => {
            // CR 616.1 + CR 702.89a: a preventer (Umbra armor) can destroy a
            // dependent permanent as part of its replacing action; that nested
            // move may itself be waiting on a replacement choice. Keep the
            // member parked until the child resolves instead of consulting the
            // next member over a live choice.
            let live_child = state.pending_replacement.is_some()
                || !matches!(
                    state.waiting_for,
                    WaitingFor::Priority { .. } | WaitingFor::ReplacementChoice { .. }
                );
            if live_child {
                if let Some(member) = owner
                    .staged
                    .as_mut()
                    .and_then(|staged| staged.members.get_mut(cursor))
                {
                    member.state = StagedBatchMemberState::PreventedWithChild;
                    member.pending_outcome = Some(StagedMemberOutcome::Prevented);
                }
                return StagedConsult::Paused;
            }
            mark_staged_member_terminal(
                state,
                owner,
                cursor,
                ZoneMoveCompletion::Prevented,
                events,
            );
            StagedConsult::Continue
        }
        ReplacementResult::NeedsChoice(player) => {
            let boundary = state
                .pending_staged_approval_boundary()
                .filter(|(identity, _)| *identity == member.identity)
                .map(|(identity, expected)| PendingZoneChangeDelivery::new(identity, expected))
                .unwrap_or_else(|| {
                    PendingZoneChangeDelivery::new(member.identity, proposed.clone())
                });
            owner.paused_current = Some(boundary);
            state.waiting_for = replacement::replacement_choice_waiting_for(player, state);
            StagedConsult::Paused
        }
    }
}

/// CR 701.8a + CR 614.6: propose the inner guarded `Battlefield → Graveyard`
/// move for an outer-approved Destroy member. This is a second, independent
/// replacement consult.
fn consult_staged_destroy_inner(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    events: &mut Vec<GameEvent>,
    member: StagedBatchMember,
    operation: StagedDestroyOperation,
) -> StagedConsult {
    let cursor = member.announcement_index as usize;
    let object_id = member.identity.object_id;
    if !state.objects.contains_key(&object_id) {
        mark_staged_member_terminal(state, owner, cursor, ZoneMoveCompletion::Remained, events);
        return StagedConsult::Continue;
    }
    let mut proposed = ProposedEvent::zone_change(
        object_id,
        Zone::Battlefield,
        Zone::Graveyard,
        operation.source,
    );
    // CR 614.5: inherit replacement opportunities already spent on the outer event.
    if let Some(ProposedEvent::Destroy { applied, .. }) = member.approved_outer.as_ref() {
        proposed.applied_set_mut().extend(applied.iter().copied());
    }
    set_staged_member_state(owner, cursor, StagedBatchMemberState::InnerConsulting);
    let drain_point = state.resolution_stack.consult_drain_point();
    let result = consult_staged_replacements(state, owner, events, |state, events| {
        replacement::count_replacement_work(|work| work.staged_inner_consults += 1);
        replacement::replace_event(state, proposed.clone(), events)
    });
    match result {
        ReplacementResult::Execute(event) => {
            retain_member_drain(state, owner, cursor, drain_point);
            record_staged_member_approval(owner, cursor, event);
            StagedConsult::Continue
        }
        ReplacementResult::Prevented => {
            // CR 616.1 + CR 614.6: a replacing action can move a dependent
            // permanent; that nested move may itself be waiting on a replacement
            // choice. Keep the
            // member parked until the child resolves instead of consulting the
            // next member over a live choice.
            let live_child = state.pending_replacement.is_some()
                || !matches!(
                    state.waiting_for,
                    WaitingFor::Priority { .. } | WaitingFor::ReplacementChoice { .. }
                );
            if live_child {
                if let Some(member) = owner
                    .staged
                    .as_mut()
                    .and_then(|staged| staged.members.get_mut(cursor))
                {
                    member.state = StagedBatchMemberState::PreventedWithChild;
                    member.pending_outcome = Some(StagedMemberOutcome::Prevented);
                }
                return StagedConsult::Paused;
            }
            mark_staged_member_terminal(
                state,
                owner,
                cursor,
                ZoneMoveCompletion::Prevented,
                events,
            );
            StagedConsult::Continue
        }
        ReplacementResult::NeedsChoice(player) => {
            let boundary = state
                .pending_zone_change_delivery_from_replacement()
                .filter(|parked| parked.member == member.identity)
                .unwrap_or_else(|| {
                    PendingZoneChangeDelivery::new(member.identity, proposed.clone())
                });
            owner.paused_current = Some(boundary);
            state.waiting_for = replacement::replacement_choice_waiting_for(player, state);
            StagedConsult::Paused
        }
    }
}

fn set_staged_member_state(
    owner: &mut PendingBatchDeliveries,
    index: usize,
    new_state: StagedBatchMemberState,
) {
    if let Some(member) = owner
        .staged
        .as_mut()
        .and_then(|staged| staged.members.get_mut(index))
    {
        member.state = new_state;
    }
}

fn record_staged_member_approval(
    owner: &mut PendingBatchDeliveries,
    index: usize,
    event: ProposedEvent,
) {
    release_staged_asking(owner, index);
    if let Some(staged) = owner.staged.as_mut() {
        if let Some(member) = staged.members.get_mut(index) {
            member.state = StagedBatchMemberState::Approved;
            member.approved_event = Some(event);
            member.pending_outcome = None;
        }
        staged.cursor = staged.cursor.max(index + 1);
    }
    owner.paused_current = None;
}

fn mark_staged_member_terminal(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    index: usize,
    terminal: ZoneMoveCompletion,
    events: &mut Vec<GameEvent>,
) {
    // CR 608.2c: the mass hand-exile counter is the completion's typed
    // `MassAllMembers` policy; a targeted or choice-selected population never
    // increments it.
    let count_hand_exile = matches!(
        owner.completion.as_ref(),
        Some(crate::types::game_state::BatchCompletion::ChangeZonePopulationSettled { tail, .. })
            if matches!(
                tail.count,
                crate::types::game_state::ChangeZoneCountPolicy::MassAllMembers
            )
    );
    // CR 400.7 + CR 608.2c: consuming the member's own exile link is the
    // completion tail's typed fact — the same tail that carries the count
    // policy. Link creation for a later return is a different producer and
    // keeps its links.
    let own_exile_links = match owner.completion.as_ref() {
        Some(crate::types::game_state::BatchCompletion::ChangeZonePopulationSettled {
            tail,
            ..
        }) => tail.own_exile_links,
        _ => crate::types::game_state::OwnExileLinkSettlement::Retain,
    };
    let mut destroyed = None;
    let mut change_zone_bookkeeping = None;
    let mut scrub_remained_damage = None;
    let state_based_death = is_state_based_death_batch(owner);
    release_staged_asking(owner, index);
    if let Some(staged) = owner.staged.as_mut() {
        if let Some(member) = staged.members.get_mut(index) {
            if let Some(destruction) = member.completed_destruction() {
                destroyed = Some(destruction);
            } else if let PendingBatchZoneChangeCause::Discard { source, .. } = member.request.cause
            {
                // CR 701.9a + CR 614.6: redirected delivery is still one discard.
                if terminal == ZoneMoveCompletion::Moved {
                    let id = member.identity.object_id;
                    crate::game::restrictions::record_discard(state, member.owner);
                    if state
                        .objects
                        .get(&id)
                        .is_some_and(|obj| obj.zone == Zone::Graveyard)
                    {
                        crate::game::restrictions::record_card_discarded(state, id);
                    }
                    events.push(GameEvent::Discarded {
                        player_id: member.owner,
                        object_id: id,
                        source_id: source,
                    });
                }
            } else if matches!(member.operation, StagedMemberOperation::ZoneMove) {
                change_zone_bookkeeping =
                    Some((member.identity.object_id, member.approved_event.clone()));
            }
            // CR 704.3: only SBA fixpoint delivery scrubs a synthetic
            // battlefield-to-battlefield redirect's unchanged lethal damage.
            if state_based_death
                && terminal == ZoneMoveCompletion::Remained
                && matches!(
                    member.approved_event.as_ref(),
                    Some(ProposedEvent::ZoneChange {
                        from: Zone::Battlefield,
                        to: Zone::Battlefield,
                        ..
                    })
                )
            {
                scrub_remained_damage = Some(member.identity.object_id);
            }
            member.state = StagedBatchMemberState::Terminal;
            member.approved_post_replacement = None;
            member.terminal = Some(terminal);
            member.pending_outcome = None;
        }
        staged.cursor = staged.cursor.max(index + 1);
    }
    owner.paused_current = None;
    if let Some(object_id) = scrub_remained_damage {
        if let Some(object) = state
            .objects
            .get_mut(&object_id)
            .filter(|object| object.zone == Zone::Battlefield)
        {
            object.damage_marked = 0;
            object.dealt_deathtouch_damage = false;
        }
    }
    if let Some((object_id, source_id)) = destroyed {
        // CR 701.8a: the singleton emits `CreatureDestroyed` for both an inner
        // `Moved` and an inner `Prevented`; the outer approval is the witness.
        events.push(GameEvent::CreatureDestroyed {
            object_id,
            source_id,
        });
    }
    if let Some((object_id, approved_event)) = change_zone_bookkeeping {
        note_change_zone_member_terminal(
            state,
            object_id,
            approved_event.as_ref(),
            terminal,
            count_hand_exile,
            own_exile_links,
        );
    }
}

/// CR 400.7 + CR 608.2c: the legacy per-member ChangeZone bookkeeping the
/// producer loop ran inline after each move. A staged member may pause before
/// delivery, so the rule runs at the delivery terminal instead — derived from
/// the member's own typed request tracking and the batch completion's typed
/// count policy, never from parallel flags.
fn note_change_zone_member_terminal(
    state: &mut GameState,
    object_id: ObjectId,
    approved_event: Option<&ProposedEvent>,
    terminal: ZoneMoveCompletion,
    count_hand_exile: bool,
    own_exile_links: crate::types::game_state::OwnExileLinkSettlement,
) {
    // `approved_event` is the member's own approved move: only a Hand->Exile
    // terminal counts toward the mass hand-exile producer.
    if count_hand_exile && terminal == ZoneMoveCompletion::Moved {
        let hand_to_exile = matches!(
            approved_event,
            Some(ProposedEvent::ZoneChange {
                from: Zone::Hand,
                to: Zone::Exile,
                ..
            })
        );
        if hand_to_exile {
            state.exiled_from_hand_this_resolution =
                state.exiled_from_hand_this_resolution.saturating_add(1);
        }
    }
    match own_exile_links {
        crate::types::game_state::OwnExileLinkSettlement::Retain => {}
        crate::types::game_state::OwnExileLinkSettlement::Consume => {
            state.exile_links.retain(|link| link.exiled_id != object_id);
        }
    }
}

fn arranges_physical_library_arrivals(owner: &PendingBatchDeliveries) -> bool {
    matches!(
        &owner.completion,
        Some(BatchCompletion::ChangeZonePopulationSettled { tail, .. })
            if tail.arrangement == ChangeZoneArrangementPlan::ArrangePhysicalLibraryArrivals
    )
}

// Take the permanent's departure snapshot before delivering any absorbed card.
fn lead_with_merge_survivor(requests: &mut [ZoneMoveRequest], survivor: ObjectId) {
    let index = requests
        .iter()
        .position(|request| request.object_id == survivor)
        .expect("physical move plan includes the merged survivor");
    requests[..=index].rotate_right(1);
}

/// CR 730.3d + CR 903.9c: approved logical departures expose physical
/// consultations, not moves. The original group still owns the permanent
/// departures; absorbed cards acquire no battlefield slot.
fn admit_staged_library_components(state: &GameState, owner: &mut PendingBatchDeliveries) -> bool {
    let admits_components = arranges_physical_library_arrivals(owner)
        || matches!(
            &owner.completion,
            Some(BatchCompletion::PutOnTopComplete { .. })
        ) && owner
            .staged
            .as_ref()
            .is_some_and(|staged| staged.members.len() > 1);
    if !admits_components {
        return false;
    }
    let staged = owner
        .staged
        .as_mut()
        .expect("approval stage has staged members");
    // Submitted ranks take their existing linked component route.
    if !staged.arrangements.is_empty() {
        return false;
    }

    let mut components = Vec::new();
    staged.destruction_member_index = None;
    staged.members.retain_mut(|member| {
        let Some(ProposedEvent::ZoneChange {
            from: Zone::Battlefield,
            to: Zone::Library,
            library_placement: Some(library_placement),
            library_shuffle: LibraryShuffleMode::PerObject,
            applied,
            performed_by,
            ..
        }) = member.approved_event.as_ref()
        else {
            return true;
        };
        if member.state != StagedBatchMemberState::Approved
            || member.merged_departure.is_some()
            || !library_placement.is_owner_arrangeable()
            || !staged_member_is_live(state, member)
        {
            return true;
        }
        let mut requests = crate::game::merge::plan_merged_component_moves(
            state,
            member.identity.object_id,
            Zone::Library,
            Some(library_placement),
            LibraryShuffleMode::PerObject,
            applied,
            *performed_by,
        );
        if requests.is_empty() {
            return true;
        }
        lead_with_merge_survivor(&mut requests, member.identity.object_id);
        components.extend(requests.iter().map(|request| {
            let mut component = new_staged_member(state, 0, request);
            component.expected_origin = Some(Zone::Battlefield);
            component.merged_departure = Some(member.identity);
            if component.identity == member.identity {
                component.approved_post_replacement = member.approved_post_replacement.take();
            }
            component
        }));
        false
    });
    if components.is_empty() {
        return false;
    }

    // The cursor was at the end of the sweep. Keep its consulted prefix,
    // including held ordinary decisions, and sweep the new requests before
    // the scheduler publishes any of them.
    staged.cursor = staged.members.len();
    staged.members.append(&mut components);
    owner.attempted.clear();
    for (index, member) in staged.members.iter_mut().enumerate() {
        member.announcement_index = index as u32;
        owner.attempted.push(member.identity.object_id);
    }
    sync_staged_requests(owner);
    true
}

/// CR 401.4: final approvals sharing an owner and fixed position form one group.
pub(crate) fn staged_arrangement_groups(
    staged: &StagedBatchDelivery,
) -> Vec<((PlayerId, LibraryPosition), Vec<usize>)> {
    let mut groups: Vec<((PlayerId, LibraryPosition), Vec<usize>)> = Vec::new();
    for (index, member) in staged.members.iter().enumerate() {
        if !matches!(
            member.state,
            StagedBatchMemberState::Approved | StagedBatchMemberState::Terminal
        ) {
            continue;
        }
        // CR 701.24a: a terminal-shuffle move's position is transient, since the
        // chained `Shuffle` randomizes the library; only a per-object
        // placement is an arrangement.
        let Some(ProposedEvent::ZoneChange {
            to: Zone::Library,
            library_placement: Some(position),
            library_shuffle: LibraryShuffleMode::PerObject,
            ..
        }) = member.approved_event.as_ref()
        else {
            continue;
        };
        // CR 401.4 + CR 401.7: one position contract, shared with checked
        // persistence; only a statically positioned arrival is arrangeable.
        if !position.is_owner_arrangeable() {
            continue;
        }
        let key = (member.owner, (**position).clone());
        match groups.iter_mut().find(|(existing, _)| *existing == key) {
            Some((_, indices)) => indices.push(index),
            None => groups.push((key, vec![index])),
        }
    }
    // Numbered blocks need a stable base: library-origin removals or a second
    // position in this library keep the ordinary per-member placement route.
    groups.retain(|((owner, position), _)| {
        !matches!(
            position,
            LibraryPosition::NthFromTop { .. } | LibraryPosition::BeneathTop { .. }
        ) || !staged.members.iter().any(|member| {
            if member.owner != *owner
                || !matches!(
                    member.state,
                    StagedBatchMemberState::Approved | StagedBatchMemberState::Terminal
                )
            {
                return false;
            }
            let Some(ProposedEvent::ZoneChange {
                from,
                to: Zone::Library,
                library_placement: Some(other_position),
                ..
            }) = member.approved_event.as_ref()
            else {
                return false;
            };
            match &**other_position {
                LibraryPosition::Top
                | LibraryPosition::Bottom
                | LibraryPosition::NthFromTop { .. }
                | LibraryPosition::BeneathTop { .. } => {
                    **other_position != *position || *from == Zone::Library
                }
                LibraryPosition::RandomWithinTop { .. } => false,
            }
        })
    });
    groups
}

/// CR 401.4: derive the private owner/position groups from final
/// approvals. Top/Bottom and domain-gated numbered positions are grouped;
/// request-origin groups replay the legacy insertion order without a prompt.
fn begin_staged_arrangement(state: &GameState, owner: &mut PendingBatchDeliveries) {
    let arrange_physical_arrivals = arranges_physical_library_arrivals(owner);
    let Some(staged) = owner.staged.as_mut() else {
        return;
    };
    let groups = staged_arrangement_groups(staged);
    // CR 401.4 + CR 730.3a: outer seeds lose redirected members only after
    // consultation. A linked child preserves the parent's full physical ranks.
    let mut arrangements = std::mem::take(&mut staged.arrangements);
    for arrangement in &mut arrangements {
        let inherited = owner
            .component_delivery_parent
            .as_ref()
            .is_some_and(|link| link.inherited_arrangements.contains(arrangement));
        if !inherited {
            arrangement.batch.members.retain(|entry| {
                staged.members.iter().any(|member| {
                    (entry.identity == member.identity
                        || entry.departing_permanent == Some(member.identity))
                        && matches!(
                            member.state,
                            StagedBatchMemberState::Approved | StagedBatchMemberState::Terminal
                        )
                        && matches!(
                            member.approved_event.as_ref(),
                            Some(ProposedEvent::ZoneChange {
                                to: Zone::Library,
                                library_placement: Some(position),
                                ..
                            }) if **position == arrangement.position
                        )
                })
            });
        }
    }
    arrangements.retain(|arrangement| !arrangement.batch.members.is_empty());
    for ((owner_id, position), indices) in groups {
        if let Some(seed) = arrangements.iter().find(|arrangement| {
            arrangement.batch.owner == owner_id && arrangement.position == position
        }) {
            debug_assert!(
                indices.iter().all(|&index| {
                    seed.batch.members.iter().any(|entry| {
                        entry.identity == staged.members[index].identity
                            || entry.departing_permanent == Some(staged.members[index].identity)
                    })
                }),
                "submitted arrangement covers every approval at its key"
            );
            continue;
        }
        let announced: Vec<&StagedBatchMember> = indices
            .iter()
            .map(|&index| &staged.members[index])
            .collect();
        // CR 730.3a: without inherited ranks, the owner orders the physical
        // cards that remain after their replacement consultations.
        let component_group = announced.iter().any(|member| {
            matches!(
                member.request.cause,
                crate::types::game_state::PendingBatchZoneChangeCause::MergedComponentRouting
            )
        });
        let needs_prompt = announced.len() >= 2
            && (component_group
                || arrange_physical_arrivals
                || announced
                    .iter()
                    .any(|member| staged_member_placement_is_replacement(member)));
        // CR 401.7: without an owner permutation the group keeps the legacy
        // sequential result. Each later arrival at the top or at a fixed slot
        // ("Nth from the top", "just beneath the top X") lands above the
        // earlier ones, so the derived block is the reverse announcement order.
        let ordered: Vec<&StagedBatchMember> = if needs_prompt {
            announced.clone()
        } else if matches!(
            position,
            LibraryPosition::Top
                | LibraryPosition::NthFromTop { .. }
                | LibraryPosition::BeneathTop { .. }
        ) {
            announced.iter().rev().copied().collect()
        } else {
            announced.clone()
        };
        let members = ordered
            .iter()
            .map(|member| {
                MassLibraryOrderMember::card(
                    member.identity,
                    member
                        .approved_event
                        .as_ref()
                        .and_then(|event| match event {
                            ProposedEvent::ZoneChange { from, .. } => Some(*from),
                            _ => None,
                        })
                        .unwrap_or(member.request.destination),
                )
            })
            .collect();
        arrangements.push(StagedLibraryArrangement {
            position,
            batch: MassLibraryOrderBatch {
                owner: owner_id,
                arranger: None,
                members,
            },
            status: if needs_prompt {
                StagedArrangementStatus::Awaiting
            } else {
                StagedArrangementStatus::Derived
            },
        });
    }
    // CR 101.4: store the groups in APNAP order, so the monotone arrangement
    // cursor IS the publication order and a later submission cannot skip a
    // still-awaiting earlier owner. The sort is stable, so an owner's own
    // groups keep the order they were announced in, and every group keeps its
    // within-group member order untouched.
    let apnap = crate::game::players::apnap_order(state);
    arrangements.sort_by_key(|arrangement| {
        apnap
            .iter()
            .position(|player| *player == arrangement.batch.owner)
            .unwrap_or(usize::MAX)
    });
    staged.arrangements = arrangements;
    staged.arrangement_cursor = 0;
    // The shared cursor restarts for delivery: every member has been consulted,
    // so `Delivering` walks the original announcement order from index 0.
    staged.cursor = 0;
    staged.stage = if staged
        .arrangements
        .iter()
        .any(|arrangement| arrangement.status == StagedArrangementStatus::Awaiting)
    {
        BatchDeliveryStage::Arranging
    } else {
        BatchDeliveryStage::Delivering
    };
    owner.paused_current = None;
    sync_staged_requests(owner);
}

fn staged_member_placement_is_replacement(member: &StagedBatchMember) -> bool {
    let Some(ProposedEvent::ZoneChange {
        to,
        library_placement,
        ..
    }) = member.approved_event.as_ref()
    else {
        return false;
    };
    *to != member.request.destination
        || library_placement.as_deref() != member.request.library_placement.as_ref()
}

/// CR 401.4 + CR 101.4: publish the cursor group's owner-addressed arrangement
/// prompt. Returns `Some(Arranging)` when a prompt was set, `None` when every
/// group is already final (the stage then becomes `Delivering`).
///
/// `begin_staged_arrangement` stored the groups in APNAP order, so the first
/// still-`Awaiting` group is the APNAP-earliest one AND the monotone cursor the
/// submission validator checks against. Nothing here may reorder them.
fn publish_next_staged_arrangement(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
) -> Option<StagedStop> {
    let staged = owner.staged.as_mut()?;
    let index = staged
        .arrangements
        .iter()
        .position(|arrangement| arrangement.status == StagedArrangementStatus::Awaiting);
    let Some(index) = index else {
        staged.stage = BatchDeliveryStage::Delivering;
        owner.paused_current = None;
        return None;
    };
    staged.arrangement_cursor = index;
    let arrangement = &mut staged.arrangements[index];
    arrangement.status = StagedArrangementStatus::Offered;
    let library_owner = arrangement.batch.owner;
    let cards: Vec<ObjectId> = arrangement
        .batch
        .members
        .iter()
        .map(|member| member.identity.object_id)
        .collect();
    // OrderOnly's shared UI labels the block "top"; both top and numbered
    // blocks are submitted in their final top-down order.
    let top_count = if matches!(
        arrangement.position,
        LibraryPosition::Top | LibraryPosition::NthFromTop { .. }
    ) {
        cards.len()
    } else {
        0
    };
    let source_id = staged
        .members
        .iter()
        .find(|member| member.owner == library_owner)
        .and_then(|member| match &member.request.cause {
            PendingBatchZoneChangeCause::Effect { source }
            | PendingBatchZoneChangeCause::Cost { source } => Some(*source),
            _ => None,
        })
        .or(owner.source_id);
    state.waiting_for = WaitingFor::new_dig_rest_split_for_batch(
        library_owner,
        library_owner,
        cards,
        top_count,
        DigRestSplitScope::OrderOnly,
        source_id,
        owner.logical_zone_change_group.logical_group_id,
    );
    Some(StagedStop::Arranging)
}

/// CR 401.4: deliver every approved member in announcement order,
/// using the tail-insertion slot for grouped fixed library positions.
fn deliver_staged_members(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    events: &mut Vec<GameEvent>,
) -> StagedStop {
    let segment_start = events.len();
    if owner.paused_current.is_none()
        && owner.staged.as_ref().is_some_and(|staged| {
            staged.cursor == 0
                && staged
                    .members
                    .first()
                    .is_some_and(|member| member.merged_departure.is_none())
        })
    {
        // CR 603.10a: consultation side effects happened before this event.
        // After delivery starts, retain the same view across any pauses.
        let approved_departures = owner
            .staged
            .as_ref()
            .expect("staged delivery has an approver")
            .members
            .iter()
            .filter(|member| member.state == StagedBatchMemberState::Approved)
            .filter_map(|member| match member.approved_event.as_ref() {
                Some(ProposedEvent::ZoneChange {
                    object_id,
                    from: Zone::Battlefield,
                    to,
                    ..
                }) if *object_id == member.identity.object_id && *to != Zone::Battlefield => {
                    Some(member.identity)
                }
                _ => None,
            })
            .collect::<HashSet<_>>();
        zones::capture_batch_departures(state, &mut owner.logical_zone_change_group, |identity| {
            approved_departures.contains(&identity)
        });
    }
    let mut entrants = SimultaneousEntrants::of(&owner.logical_zone_change_group);
    loop {
        let Some(member) = owner
            .staged
            .as_ref()
            .and_then(|staged| staged.members.get(staged.cursor))
            .cloned()
        else {
            return StagedStop::Delivered;
        };
        let cursor = member.announcement_index as usize;
        match member.state {
            StagedBatchMemberState::Terminal | StagedBatchMemberState::Abandoned => {
                advance_staged_cursor(owner, cursor);
                continue;
            }
            StagedBatchMemberState::Approved => {}
            StagedBatchMemberState::Unconsulted if is_state_based_death_batch(owner) => {
                // CR 704.3: recover legacy per-member SBA saves without
                // delivering an unconsulted suffix.
                owner.staged.as_mut().expect("SBA owner is staged").stage =
                    BatchDeliveryStage::Approving;
                return StagedStop::Delivered;
            }
            _ => return StagedStop::Paused,
        }
        let live_identity = state
            .objects
            .get(&member.identity.object_id)
            .map(ObjectIncarnationRef::from_object);
        if live_identity != Some(member.identity) {
            // CR 400.7: the approved object left before delivery (moved by
            // another member's replacement, such as an Umbra's armor destroying
            // its Aura, or by anything else while a decision was asked). It is
            // a new object this instruction cannot move, exactly as a member
            // that left before consultation: preempted, with no terminal of
            // its own and no `CreatureDestroyed`. A departure inside this
            // logical action is finalized from its own occurrence.
            mark_staged_member_preempted(owner, cursor);
            continue;
        }
        let Some(event) = member.approved_event.clone() else {
            mark_staged_member_terminal(state, owner, cursor, ZoneMoveCompletion::Remained, events);
            continue;
        };
        let event_cause = match &event {
            ProposedEvent::ZoneChange { cause, .. } => *cause,
            _ => {
                mark_staged_member_terminal(
                    state,
                    owner,
                    cursor,
                    ZoneMoveCompletion::Remained,
                    events,
                );
                continue;
            }
        };
        let explicit_index = staged_arrangement_slot(state, owner, &member);
        let delivery_start = events.len();
        // CR 614.13a + CR 616.1: hand the population snapshot and the retained
        // drain to the aura-host delivery, which reinstalls them on Deliver.
        let to_battlefield = matches!(
            &event,
            ProposedEvent::ZoneChange {
                to: Zone::Battlefield,
                ..
            }
        );
        let population_devour_snapshot = (to_battlefield
            && crate::game::engine_replacement::object_has_devour_replacement(
                state,
                member.identity.object_id,
            ))
        .then(|| {
            owner
                .staged
                .as_ref()
                .and_then(|staged| staged.population_devour_snapshot.clone())
        })
        .flatten();
        let approved_post_replacement = owner
            .staged
            .as_mut()
            .and_then(|staged| staged.members.get_mut(cursor))
            .and_then(|member| member.approved_post_replacement.take());
        let inherited_arrangements = owner.staged.as_ref().map_or_else(Vec::new, |staged| {
            staged
                .arrangements
                .iter()
                .filter(|arrangement| {
                    arrangement
                        .batch
                        .members
                        .iter()
                        .any(|entry| entry.departing_permanent == Some(member.identity))
                })
                .cloned()
                .collect()
        });
        let delivery_owner = Some(MemberDeliveryOwner {
            group: owner.logical_zone_change_group.logical_group_id,
            member: member.identity,
            expected_event: Some(event.clone()),
            population_devour_snapshot,
            approved_post_replacement,
            inherited_arrangements,
        });
        match entrants.deliver_member(state, member.identity.object_id, |state| {
            deliver_replaced_zone_change_with_aura_host(
                state,
                member.identity.object_id,
                member.identity,
                event.clone(),
                event_cause,
                member.request.exile_duration.as_ref(),
                member.request.exile_controller,
                matches!(
                    member.request.exile_tracking,
                    ZoneDeliveryExileTracking::TrackBySource
                ),
                PausedEntryAttackSeat::ResumingOwner,
                explicit_index,
                delivery_owner,
                events,
            )
        }) {
            AuraAwareZoneDelivery::Completed(completion) => {
                mark_staged_member_terminal(state, owner, cursor, completion, events);
                // CR 614.13a: retire this completed member's eligibility frame.
                state.clear_completed_active_devour_snapshot();
            }
            AuraAwareZoneDelivery::NeedsChoice(_) | AuraAwareZoneDelivery::NeedsAuraHostChoice => {
                // Keep the authoritative parked boundary and retain this
                // member's own delivered slice; the drain derives the terminal
                // from it when no sidecar classification exists. A host choice
                // pauses AFTER the entry was delivered, so its retained slice
                // already witnesses the member's terminal.
                let paused_current = staged_delivery_pause(
                    state,
                    owner.logical_zone_change_group.logical_group_id,
                    &member,
                    &event,
                    &events[delivery_start..],
                );
                let collector = staged_segment_collector(owner);
                retain_batch_segment(
                    state,
                    &mut owner.logical_zone_change_group,
                    &events[segment_start..delivery_start],
                    owner.component_delivery_parent.as_ref(),
                    collector,
                )
                .expect("staged batch retains its exact delivered segment");
                owner.paused_current = Some(paused_current);
                return StagedStop::Paused;
            }
        }
    }
}

/// CR 616.1: retain the approved consultation's post-replacement drain
/// on the member.
fn retain_member_drain(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    cursor: usize,
    point: (crate::types::resolution::ChildStackDepth, Option<usize>),
) {
    let Some(drain) = state
        .resolution_stack
        .retain_consultation_post_replacement(point)
    else {
        return;
    };
    attach_member_drain(owner, cursor, drain);
}

fn attach_member_drain(
    owner: &mut PendingBatchDeliveries,
    cursor: usize,
    drain: crate::types::game_state::PostReplacementDrainStack,
) {
    if let Some(member) = owner
        .staged
        .as_mut()
        .and_then(|staged| staged.members.get_mut(cursor))
    {
        match member.approved_post_replacement.as_mut() {
            Some(existing) => existing.append_retained(drain),
            None => member.approved_post_replacement = Some(drain),
        }
    }
}

/// Build the pause record for one delivery-stage pause, preferring a component
/// child's retained parent boundary to its component-specific replacement.
/// Retain this member's own delivered slice for terminal derivation.
fn staged_delivery_pause(
    state: &GameState,
    group: LogicalZoneChangeGroupId,
    member: &StagedBatchMember,
    event: &ProposedEvent,
    delivery_events: &[GameEvent],
) -> PendingZoneChangeDelivery {
    // CR 903.9b + CR 903.9c: a commander's component replacement is a child
    // event; its parent must retain the original whole-permanent boundary.
    let delegated = state
        .active_batch_delivery()
        .and_then(|child| child.component_delivery_parent.as_ref())
        .filter(|parent| parent.parent_group_id == group);
    let mut paused = delegated
        .map(|parent| PendingZoneChangeDelivery::new(parent.member, parent.expected_event.clone()))
        .or_else(|| {
            state
                .pending_zone_change_delivery_from_replacement()
                .filter(|parked| parked.member == member.identity)
        })
        .unwrap_or_else(|| PendingZoneChangeDelivery::new(member.identity, event.clone()));
    paused.face_down_in_exile = member.request.face_down_in_exile;
    paused.append_delivery_events(delivery_events);
    paused
}

fn advance_staged_cursor(owner: &mut PendingBatchDeliveries, index: usize) {
    release_staged_asking(owner, index);
    if let Some(staged) = owner.staged.as_mut() {
        staged.cursor = staged.cursor.max(index + 1);
    }
    owner.paused_current = None;
}

/// Tail-insertion slot for a grouped fixed-position member. `None` keeps the
/// ordinary placement arm for members outside the grouping domain.
fn staged_arrangement_slot(
    state: &GameState,
    owner: &PendingBatchDeliveries,
    member: &StagedBatchMember,
) -> Option<usize> {
    let staged = owner.staged.as_ref()?;
    let Some(ProposedEvent::ZoneChange {
        to: Zone::Library,
        library_placement: Some(position),
        ..
    }) = member.approved_event.as_ref()
    else {
        return None;
    };
    let arrangement = staged.arrangements.iter().find(|arrangement| {
        arrangement.batch.owner == member.owner
            && arrangement.position == **position
            && arrangement
                .batch
                .members
                .iter()
                .any(|ordered| ordered.identity == member.identity)
    })?;
    let rank = arrangement
        .batch
        .members
        .iter()
        .position(|ordered| ordered.identity == member.identity)?;
    let library = state.library_of(arrangement.batch.owner);
    let in_library = library.contains(&member.identity.object_id);
    let len_after_removal = library.len().saturating_sub(usize::from(in_library));
    // CR 400.7: cross-zone arrivals have a new incarnation; a library reorder
    // retains its incarnation and is present only after its own Moved terminal.
    let present = arrangement
        .batch
        .members
        .iter()
        .enumerate()
        .filter_map(|(rank, ordered)| {
            let position = library
                .iter()
                .position(|id| *id == ordered.identity.object_id)?;
            let delivered = if ordered.origin == Zone::Library {
                staged.members.iter().any(|candidate| {
                    candidate.identity == ordered.identity
                        && candidate.state == StagedBatchMemberState::Terminal
                        && candidate.terminal == Some(ZoneMoveCompletion::Moved)
                })
            } else {
                state
                    .objects
                    .get(&ordered.identity.object_id)
                    .is_some_and(|object| object.incarnation != ordered.identity.incarnation)
            };
            delivered.then_some((rank, position))
        });
    match &arrangement.position {
        LibraryPosition::NthFromTop { .. } => {
            // Numbered blocks require a stable contiguous base. Top/Bottom
            // may legally interleave present arrivals with library-origin
            // members still awaiting their reorder (CR 401.4).
            debug_assert!(
                {
                    let (count, first, last) = present.clone().fold(
                        (0usize, usize::MAX, 0usize),
                        |(count, first, last), (_, position)| {
                            (count + 1, first.min(position), last.max(position))
                        },
                    );
                    count == 0 || last - first + 1 == count
                },
                "present arranged members occupy contiguous library positions"
            );
        }
        LibraryPosition::Top
        | LibraryPosition::Bottom
        | LibraryPosition::BeneathTop { .. }
        | LibraryPosition::RandomWithinTop { .. } => {}
    }
    Some(zones::arranged_library_slot(
        len_after_removal,
        present.map(|(rank, _)| rank),
        rank,
        &arrangement.position,
    ))
}

fn staged_effect_discard_source(owner: &PendingBatchDeliveries) -> Option<ObjectId> {
    let members = &owner.staged.as_ref()?.members;
    let cause = &members.first()?.request.cause;
    let PendingBatchZoneChangeCause::Discard {
        source: Some(source),
        ..
    } = cause
    else {
        return None;
    };
    members
        .iter()
        .all(|member| &member.request.cause == cause)
        .then_some(*source)
}

/// CR 603.10a: entry for an admitted batch. The owner is driven
/// detached and parked only if the batch pauses or needs an arrangement prompt.
fn deliver_staged_batch_entry(
    state: &mut GameState,
    reqs: Vec<ZoneMoveRequest>,
    logical_zone_change_group: LogicalZoneChangeGroup,
    staged: StagedBatchDelivery,
    component_delivery_parent: Option<PendingComponentDeliveryParent>,
    completion: &mut Option<BatchCompletion>,
    events: &mut Vec<GameEvent>,
) -> BatchDeliveryResult {
    let run_start = events.len();
    let mut owner = new_staged_owner(
        state,
        &reqs,
        logical_zone_change_group,
        staged,
        component_delivery_parent,
    );
    owner.completion = completion.take();
    let member_stack_start = state.resolution_stack.capture_child_boundary();
    match run_staged_batch(state, &mut owner, events, run_start) {
        StagedStop::Paused | StagedStop::Arranging => {
            let parked = state.park_batch_delivery_for_paused_member(owner, member_stack_start);
            BatchDeliveryResult::NeedsChoice(parked)
        }
        StagedStop::Delivered => {
            // The caller completes the logical group; record every terminal
            // first so `validate_complete` never sees a Pending slot.
            record_staged_terminals_for_settlement(&mut owner, &events[run_start..]);
            if let Some(source) = staged_effect_discard_source(&owner) {
                crate::game::effects::finalize_staged_effect_discards(
                    state, source, events, run_start,
                );
            }
            *completion = owner.completion.take();
            BatchDeliveryResult::Done(Box::new(owner.logical_zone_change_group))
        }
    }
}

/// The outcome of one admitted family entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StagedFamilyOutcome {
    Settled,
    Paused,
}

/// CR 701.8a + CR 603.10a: enter one admitted destruction population. On a
/// synchronous delivery the entry settles the whole owner (including its
/// `DestroyPopulationSettled` completion) and returns nothing to a producer
/// tail; on a pause it parks the exact owner with its completion.
pub(crate) fn deliver_staged_destroy_batch(
    state: &mut GameState,
    reqs: Vec<ZoneMoveRequest>,
    logical_zone_change_group: LogicalZoneChangeGroup,
    ability: &crate::types::ability::ResolvedAbility,
    source: Option<ObjectId>,
    cant_regenerate: bool,
    events: &mut Vec<GameEvent>,
) -> StagedFamilyOutcome {
    replacement::count_replacement_work(|work| work.destroy_stagings += 1);
    let event_start = events.len();
    let mut staged = new_staged_batch(state, &reqs, Vec::new());
    for member in &mut staged.members {
        // CR 701.8a: a destruction population leaves the battlefield.
        member.expected_origin = Some(Zone::Battlefield);
        member.operation = StagedMemberOperation::Destroy(StagedDestroyOperation {
            source,
            cant_regenerate,
            outer: StagedDestroyOuterApproval::Unapproved,
        });
    }
    let mut owner = new_staged_owner(state, &reqs, logical_zone_change_group, staged, None);
    owner.completion = Some(BatchCompletion::DestroyPopulationSettled {
        ability: Box::new(ability.clone()),
        pending_return_result_producer: ability.declares_return_result.map(|declaration| {
            (
                state
                    .active_return_result_occurrence
                    .expect("destroy result has an active occurrence"),
                declaration.id(),
            )
        }),
        settled_destroyed: None,
    });
    let boundary = state.resolution_stack.capture_child_boundary();
    match run_staged_batch(state, &mut owner, events, event_start) {
        StagedStop::Paused | StagedStop::Arranging => {
            state.repark_batch_owner_below_children(owner, boundary);
            StagedFamilyOutcome::Paused
        }
        StagedStop::Delivered => {
            record_staged_terminals_for_settlement(&mut owner, &events[event_start..]);
            let deferred_events = owner.deferred_events.clone();
            // CR 608.2c + CR 603.2c: settle only this Destroy instruction's
            // newly emitted slice. Settling the shared action buffer would
            // re-collect an earlier modal instruction's ZoneChanged events.
            let mut scoped_events = events[event_start..].to_vec();
            settle_batch_owner(state, owner, deferred_events, &mut scoped_events);
            events.truncate(event_start);
            events.extend(scoped_events);
            StagedFamilyOutcome::Settled
        }
    }
}

/// CR 701.8a + CR 616.1: a report-only owner for riders and legacy outer resumes.
pub(crate) fn admit_staged_single_destroy_events_only(
    state: &mut GameState,
    object_id: ObjectId,
    source: Option<ObjectId>,
    cant_regenerate: bool,
    already_approved: Option<ProposedEvent>,
    events: &mut Vec<GameEvent>,
) -> StagedFamilyOutcome {
    replacement::count_replacement_work(|work| work.destroy_stagings += 1);
    let event_start = events.len();
    let requests = vec![ZoneMoveRequest::state_based_action(
        object_id,
        Zone::Graveyard,
    )];
    let group = crate::game::triggers::allocate_logical_zone_change_group(
        state,
        &ZoneChangeAnnouncement::all(&[object_id], Zone::Graveyard),
    );
    let mut staged = new_staged_batch(state, &requests, Vec::new());
    let identity = staged.members[0].identity;
    let approved_admission = already_approved.is_some();
    let member = &mut staged.members[0];
    member.expected_origin = Some(Zone::Battlefield);
    member.operation = StagedMemberOperation::Destroy(StagedDestroyOperation {
        source,
        cant_regenerate,
        outer: StagedDestroyOuterApproval::Unapproved,
    });
    if let Some(approved) = already_approved {
        record_staged_destroy_outer_approval(member, approved);
        member.state = StagedBatchMemberState::InnerConsulting;
    }
    if approved_admission {
        staged.cursor = 1;
        staged.asking = Some(identity);
    }
    let mut owner = new_staged_owner(state, &requests, group, staged, None);
    owner.completion = Some(BatchCompletion::DestroyEventsOnlySettled);
    let boundary = state.resolution_stack.capture_child_boundary();
    match run_staged_batch(state, &mut owner, events, event_start) {
        StagedStop::Paused | StagedStop::Arranging => {
            state.repark_batch_owner_below_children(owner, boundary);
            StagedFamilyOutcome::Paused
        }
        StagedStop::Delivered => {
            record_staged_terminals_for_settlement(&mut owner, &events[event_start..]);
            let deferred_events = owner.deferred_events.clone();
            let mut scoped_events = events[event_start..].to_vec();
            settle_batch_owner(state, owner, deferred_events, &mut scoped_events);
            events.truncate(event_start);
            events.extend(scoped_events);
            StagedFamilyOutcome::Settled
        }
    }
}

/// CR 704.3 + CR 704.5f-h: one mixed check; zero toughness moves, lethal
/// damage destroys without a source. No effect result is published.
pub(crate) fn admit_staged_state_based_deaths(
    state: &mut GameState,
    deaths: &[crate::game::sba::CreatureDeathSba],
    logical_zone_change_group: LogicalZoneChangeGroup,
    events: &mut Vec<GameEvent>,
) -> StagedFamilyOutcome {
    debug_assert!(!deaths.is_empty(), "an empty SBA check allocates no owner");
    replacement::count_replacement_work(|work| work.destroy_stagings += 1);
    let event_start = events.len();
    let requests: Vec<_> = deaths
        .iter()
        .map(|death| ZoneMoveRequest::state_based_action(death.object_id(), Zone::Graveyard))
        .collect();
    let mut staged = new_staged_batch(state, &requests, Vec::new());
    for (member, death) in staged.members.iter_mut().zip(deaths) {
        member.expected_origin = Some(Zone::Battlefield);
        member.operation = match death {
            crate::game::sba::CreatureDeathSba::Destroy(_) => {
                StagedMemberOperation::Destroy(StagedDestroyOperation {
                    source: None,
                    cant_regenerate: false,
                    outer: StagedDestroyOuterApproval::Unapproved,
                })
            }
            crate::game::sba::CreatureDeathSba::ZeroToughness(_) => StagedMemberOperation::ZoneMove,
        };
    }
    let mut owner = new_staged_owner(state, &requests, logical_zone_change_group, staged, None);
    owner.completion = Some(BatchCompletion::StateBasedDestroyPopulationSettled {
        settled_deaths: None,
    });
    // CR 704.3: an old combat-assignment prompt is not a replacement child.
    let previous_waiting = std::mem::replace(
        &mut state.waiting_for,
        WaitingFor::Priority {
            player: state.active_player,
        },
    );
    let boundary = state.resolution_stack.capture_child_boundary();
    match run_staged_batch(state, &mut owner, events, event_start) {
        StagedStop::Paused | StagedStop::Arranging => {
            state.repark_batch_owner_below_children(owner, boundary);
            StagedFamilyOutcome::Paused
        }
        StagedStop::Delivered => {
            record_staged_terminals_for_settlement(&mut owner, &events[event_start..]);
            let deferred_events = owner.deferred_events.clone();
            let mut scoped_events = events[event_start..].to_vec();
            settle_batch_owner(state, owner, deferred_events, &mut scoped_events);
            events.truncate(event_start);
            events.extend(scoped_events);
            state.waiting_for = previous_waiting;
            StagedFamilyOutcome::Settled
        }
    }
}

/// CR 608.2c + CR 603.10a: the ChangeZone family's synchronous delivery result.
///
/// `Settled` carries the delivered group and its member terminals inline.
/// Synchronous callers consume this result immediately rather than retaining
/// the population, so boxing the payload would add a heap indirection and an
/// allocation per settled move without saving retained state.
#[allow(clippy::large_enum_variant)]
pub(crate) enum StagedChangeZoneOutcome {
    Settled {
        group: LogicalZoneChangeGroup,
        members: Vec<StagedBatchMember>,
    },
    Paused,
}

/// CR 608.2c + CR 603.10a: enter one admitted ChangeZone population. The group
/// is moved by value into the child, which is its single logical owner; on a
/// pause the ChangeZone parent marker is installed immediately below the batch
/// child and the tail rides the batch's typed completion.
pub(crate) fn deliver_staged_change_zone_batch(
    state: &mut GameState,
    reqs: Vec<ZoneMoveRequest>,
    logical_zone_change_group: LogicalZoneChangeGroup,
    tail: crate::types::game_state::ChangeZoneBatchTail,
    expected_origin: Option<Zone>,
    events: &mut Vec<GameEvent>,
) -> StagedChangeZoneOutcome {
    let event_start = events.len();
    let tail_collector = tail.entry_collector;
    let group_id = logical_zone_change_group.logical_group_id;
    let mut staged = new_staged_batch(state, &reqs, Vec::new());
    // CR 400.7: carry the producer's origin snapshot so a member
    // that moved during a preceding pause is refused before any replacement is
    // offered for it, matching the ordinary per-member guard.
    for member in &mut staged.members {
        member.expected_origin = expected_origin;
    }
    // Each first-run population owns its transient producer-tail anchor.
    state.staged_population_parent = None;
    // CR 614.13a: freeze eligibility before any population member enters.
    staged.population_devour_snapshot = state.install_change_zone_batch_marker(group_id, &reqs);
    let child_stack_start = state.resolution_stack.capture_child_boundary();
    let mut owner = new_staged_owner(state, &reqs, logical_zone_change_group, staged, None);
    owner.completion = Some(BatchCompletion::ChangeZonePopulationSettled {
        tail: Box::new(tail),
        settled: None,
    });
    match run_staged_batch(state, &mut owner, events, event_start) {
        StagedStop::Paused | StagedStop::Arranging => {
            state.repark_batch_owner_below_children(owner, child_stack_start);
            state.staged_population_parent =
                Some(crate::types::game_state::StagedPopulationParent {
                    group: group_id,
                    batch_depth: child_stack_start,
                });
            StagedChangeZoneOutcome::Paused
        }
        StagedStop::Delivered => {
            let retired = state.take_change_zone_batch_marker(group_id);
            debug_assert!(
                retired,
                "a synchronously delivered staged ChangeZone retires its marker"
            );
            record_staged_terminals_for_settlement(&mut owner, &events[event_start..]);
            let mut group = owner.logical_zone_change_group;
            let members = owner
                .staged
                .as_ref()
                .map(|staged| staged.members.clone())
                .unwrap_or_default();
            // CR 603.10 + CR 603.6a + CR 611.2e: a later "is/has" instruction of this resolution
            // that applies with the entry takes the entries to the post-action collector, whole
            // group or none (CR 603.2c), as `change_zone::resolve_all` does for a population that
            // is not staged.
            let collector = tail_collector.for_group(&group, &events[event_start..]);
            crate::game::triggers::complete_logical_zone_trigger_collection_for(
                state,
                &mut group,
                &mut events[event_start..],
                collector,
            )
            .expect("completed ChangeZone owns every terminal member outcome");
            // CR 603.7b: a delayed trigger still sees this population's departures, so the
            // ordinary collectors claim them. A battlefield entry stays unclaimed, exactly as
            // for a population that is not staged: the post-action scan needs it to know when
            // the entrant joined the battlefield (CR 603.10, issue #8160), and the group's own
            // collection is recognised there as already collected.
            crate::game::triggers::mark_logical_zone_events_consumed_before_priority_for(
                state,
                &group,
                &events[event_start..],
                crate::game::triggers::EntryOccurrenceCollector::AfterSimultaneousEntryEffects,
                crate::game::triggers::ConsumedTriggerEventScope::OrdinaryCollectorsOnly,
                crate::game::triggers::DelayedDepartureHandoff::PinnedOnly,
            );
            StagedChangeZoneOutcome::Settled { group, members }
        }
    }
}

/// CR 616.1: identify the staged member whose replacement prompt is
/// parked. The owner key is the exact parked boundary — not a live-object
/// lookup — so a modified proposal or a changed incarnation cannot be consumed
/// as this member's approval. Returns the group and whether the member still
/// has no retained outcome.
pub(crate) fn staged_approval_owner(
    state: &GameState,
    parked: &PendingZoneChangeDelivery,
) -> Option<(LogicalZoneChangeGroupId, bool)> {
    staged_approval_owner_for(state, parked.member, &parked.expected_event)
}

/// CR 616.1: the exact parked boundary a staged consultation owns,
/// for either an outer `Destroy` proposal or a zone change.
pub(crate) fn staged_approval_owner_for(
    state: &GameState,
    identity: ObjectIncarnationRef,
    expected_event: &ProposedEvent,
) -> Option<(LogicalZoneChangeGroupId, bool)> {
    let (batch, member) = parked_staged_approval_member(state, identity, expected_event)?;
    Some((
        batch.logical_zone_change_group.logical_group_id,
        member.pending_outcome.is_none(),
    ))
}

fn parked_staged_approval_member<'a>(
    state: &'a GameState,
    identity: ObjectIncarnationRef,
    expected_event: &ProposedEvent,
) -> Option<(&'a PendingBatchDeliveries, &'a StagedBatchMember)> {
    // CR 616.1: the owner is on top, or directly below the asking member's own
    // ready drain (put back when its held decision was published).
    let batch = state.active_batch_delivery().or_else(|| {
        state
            .resolution_stack
            .batch_delivery_below_ready_post_replacement()
    })?;
    let staged = batch.staged.as_ref()?;
    if staged.stage != BatchDeliveryStage::Approving {
        return None;
    }
    let asking = staged.asking?;
    let member = staged
        .members
        .iter()
        .find(|member| member.identity == asking)?;
    let paused = batch.paused_current.as_ref()?;
    if paused.terminal_completion.is_some()
        || !paused.captures(identity, expected_event)
        || identity != member.identity
    {
        return None;
    }
    let compatible = match (&member.operation, expected_event) {
        (StagedMemberOperation::ZoneMove, ProposedEvent::Discard { .. }) => {
            matches!(
                member.request.cause,
                PendingBatchZoneChangeCause::Discard { .. }
            ) && member.state == StagedBatchMemberState::OuterConsulting
        }
        (StagedMemberOperation::ZoneMove, ProposedEvent::ZoneChange { .. }) => true,
        (StagedMemberOperation::Destroy(_), ProposedEvent::Destroy { .. }) => {
            member.state == StagedBatchMemberState::OuterConsulting
        }
        (StagedMemberOperation::Destroy(_), ProposedEvent::ZoneChange { .. }) => {
            member.state == StagedBatchMemberState::InnerConsulting
        }
        _ => false,
    };
    if !compatible {
        return None;
    }
    Some((batch, member))
}

/// Whether the staged owner still has work before the shared Execute epilogue.
pub(crate) enum StagedConsultationHandback {
    NotOwned,
    Parked(Box<WaitingFor>),
    Settled,
}

/// CR 614.6 + CR 616.1: retain one staged consultation result, then continue
/// approval and delivery for its whole population. Report settlement only when
/// the completion left no live prompt for the shared Execute epilogue to preserve.
///
/// `run_start` is where the answering action's events begin: everything from
/// there was produced by this member's consultation.
pub(crate) fn record_staged_batch_consultation_result(
    state: &mut GameState,
    group_id: LogicalZoneChangeGroupId,
    outcome: StagedMemberOutcome,
    events: &mut Vec<GameEvent>,
    run_start: usize,
) -> StagedConsultationHandback {
    // CR 616.1: detach the approved drain before checking for its batch owner.
    let mut retained = if matches!(outcome, StagedMemberOutcome::Approved(_)) {
        state
            .resolution_stack
            .take_ready_post_replacement_above_batch(group_id)
    } else {
        None
    };
    if state
        .active_batch_delivery()
        .is_none_or(|pending| pending.logical_zone_change_group.logical_group_id != group_id)
    {
        if let Some(drain) = retained.take() {
            state.resolution_stack.push_post_replacement(drain);
        }
        return StagedConsultationHandback::NotOwned;
    }
    let Some(mut owner) = state
        .resolution_stack
        .take_active_batch_delivery()
        .ok()
        .flatten()
    else {
        if let Some(drain) = retained.take() {
            state.resolution_stack.push_post_replacement(drain);
        }
        return StagedConsultationHandback::NotOwned;
    };
    let boundary = state.resolution_stack.capture_child_boundary();
    let refuse =
        |state: &mut GameState,
         owner: PendingBatchDeliveries,
         retained: Option<crate::types::game_state::PostReplacementDrainStack>| {
            state.repark_batch_owner_below_children(owner, boundary);
            if let Some(drain) = retained {
                state.resolution_stack.push_post_replacement(drain);
            }
        };
    let approving = owner
        .staged
        .as_ref()
        .is_some_and(|staged| staged.stage == BatchDeliveryStage::Approving);
    if !approving {
        refuse(state, owner, retained);
        return StagedConsultationHandback::NotOwned;
    }
    // CR 616.1: the result belongs to the asking member, by identity.
    let Some(cursor) = staged_asking_index(&owner) else {
        refuse(state, owner, retained);
        return StagedConsultationHandback::NotOwned;
    };
    let staged = owner.staged.as_mut().expect("checked staged");
    let Some(member) = staged.members.get_mut(cursor) else {
        refuse(state, owner, retained);
        return StagedConsultationHandback::NotOwned;
    };
    if member.pending_outcome.is_some() {
        let waiting = state.waiting_for.clone();
        refuse(state, owner, retained);
        return StagedConsultationHandback::Parked(Box::new(waiting));
    }
    if !retain_asking_member_outcome(state, &mut owner, cursor, outcome, &mut retained, events) {
        let waiting = state.waiting_for.clone();
        let approval_end = events.len();
        park_staged_run_events(state, &mut owner, events, run_start, approval_end);
        refuse(state, owner, retained);
        return StagedConsultationHandback::Parked(Box::new(waiting));
    }
    continue_staged_batch_after_answer(state, owner, events, run_start, boundary)
}

/// CR 614.6 + CR 616.1: retain the asking member `cursor`'s consultation
/// result, with the approved consultation's ready drain (`retained`). A
/// replacement applied for the member may have left a live child (CR 702.89a:
/// Umbra armor destroying its Aura); CR 101.4d: that newly exposed decision is
/// held like any other, to be asked in APNAP order. Returns `false` when a
/// decision stays published instead: a child that cannot be held, or an
/// outcome that cannot be finalized yet. Any drain not attached is left in
/// `retained` for the caller to put back.
fn retain_asking_member_outcome(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    cursor: usize,
    outcome: StagedMemberOutcome,
    retained: &mut Option<crate::types::game_state::PostReplacementDrainStack>,
    events: &mut Vec<GameEvent>,
) -> bool {
    let live_child = state.pending_replacement.is_some()
        || !matches!(
            state.waiting_for,
            WaitingFor::Priority { .. } | WaitingFor::ReplacementChoice { .. }
        );
    let prevented = matches!(outcome, StagedMemberOutcome::Prevented);
    let member = &mut owner
        .staged
        .as_mut()
        .expect("the asking member is staged")
        .members[cursor];
    member.pending_outcome = Some(outcome);
    if live_child {
        if prevented {
            member.state = StagedBatchMemberState::PreventedWithChild;
        }
        if let Some(drain) = retained.take() {
            attach_member_drain(owner, cursor, drain);
        }
        let point = state.resolution_stack.consult_drain_point();
        if !hold_parked_decision(state, owner, cursor, point, ParkedDecisionKind::LiveChild) {
            return false;
        }
        release_staged_asking(owner, cursor);
        return true;
    }
    state.waiting_for = WaitingFor::Priority {
        player: state.active_player,
    };
    if !finalize_staged_pending_outcome_on(state, owner, events) {
        return false;
    }
    if let Some(drain) = retained.take() {
        attach_member_drain(owner, cursor, drain);
    }
    true
}

/// Run a staged owner on after an answer settled its asking member: the
/// scheduler asks the next decision, or the batch arranges and delivers.
fn continue_staged_batch_after_answer(
    state: &mut GameState,
    mut owner: PendingBatchDeliveries,
    events: &mut Vec<GameEvent>,
    run_start: usize,
    boundary: crate::types::resolution::ChildStackDepth,
) -> StagedConsultationHandback {
    let stop = run_staged_batch(state, &mut owner, events, run_start);
    if stop == StagedStop::Delivered {
        let deferred_events = owner.deferred_events.clone();
        settle_batch_owner(state, owner, deferred_events, events);
        if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            StagedConsultationHandback::Settled
        } else {
            StagedConsultationHandback::Parked(Box::new(state.waiting_for.clone()))
        }
    } else {
        state.repark_batch_owner_below_children(owner, boundary);
        StagedConsultationHandback::Parked(Box::new(state.waiting_for.clone()))
    }
}

/// The only child-settlement entry for Approving. Moves the retained outcome
/// into the asking member once no child or replacement is live.
fn finalize_staged_pending_outcome_on(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    events: &mut Vec<GameEvent>,
) -> bool {
    if state.pending_replacement.is_some()
        || !matches!(state.waiting_for, WaitingFor::Priority { .. })
    {
        return false;
    }
    let Some(staged) = owner.staged.as_mut() else {
        return false;
    };
    if staged.stage != BatchDeliveryStage::Approving {
        return false;
    }
    // CR 616.1: the asking member's retained outcome, by identity.
    let Some(asking) = staged.asking else {
        return false;
    };
    let Some(cursor) = staged
        .members
        .iter()
        .position(|member| member.identity == asking)
    else {
        return false;
    };
    let member = &mut staged.members[cursor];
    // CR 800.4b + CR 616.1: an exact paused entry can finish as Remained
    // without an Execute/Prevented consultation handback when its intended
    // controller leaves. Consume that retained terminal through the same
    // asking-member authority; it is neither approval nor replacement prevention.
    if member.state == StagedBatchMemberState::InnerConsulting
        && member.pending_outcome.is_none()
        && owner.paused_current.as_ref().is_some_and(|paused| {
            paused.member == member.identity
                && paused.terminal_completion == Some(ZoneMoveCompletion::Remained)
                && matches!(paused.expected_event, ProposedEvent::ZoneChange { .. })
        })
    {
        mark_staged_member_terminal(state, owner, cursor, ZoneMoveCompletion::Remained, events);
        return true;
    }
    let Some(outcome) = member.pending_outcome.clone() else {
        return false;
    };
    match (member.state, outcome) {
        (
            StagedBatchMemberState::OuterConsulting,
            StagedMemberOutcome::Approved(ProposedEvent::Discard { applied, .. }),
        ) if matches!(
            member.request.cause,
            PendingBatchZoneChangeCause::Discard { .. }
        ) =>
        {
            member.request.replacement_applied = applied;
            member.state = StagedBatchMemberState::InnerConsulting;
            member.pending_outcome = None;
            owner.paused_current = None;
            true
        }
        (
            StagedBatchMemberState::OuterConsulting,
            StagedMemberOutcome::Approved(approved @ ProposedEvent::Destroy { .. }),
        ) => {
            // CR 701.8a: outer approval, not delivery. The member stays the
            // asking one and the driver runs its second, inner consult.
            member.state = StagedBatchMemberState::InnerConsulting;
            member.pending_outcome = None;
            approve_staged_destroy_outer(owner, cursor, approved);
            owner.paused_current = None;
            true
        }
        (
            StagedBatchMemberState::OuterConsulting
            | StagedBatchMemberState::InnerConsulting
            | StagedBatchMemberState::PreventedWithChild,
            StagedMemberOutcome::Approved(event),
        ) => {
            member.approved_event = Some(event);
            member.state = StagedBatchMemberState::Approved;
            member.pending_outcome = None;
            staged.asking = None;
            owner.paused_current = None;
            true
        }
        (
            StagedBatchMemberState::OuterConsulting
            | StagedBatchMemberState::InnerConsulting
            | StagedBatchMemberState::PreventedWithChild,
            StagedMemberOutcome::Prevented,
        ) => {
            let destroyed = member.completed_destruction();
            member.approved_post_replacement = None;
            member.terminal = Some(ZoneMoveCompletion::Prevented);
            member.state = StagedBatchMemberState::Terminal;
            member.pending_outcome = None;
            staged.asking = None;
            owner.paused_current = None;
            if let Some((object_id, source_id)) = destroyed {
                // CR 701.8a: an inner prevention after outer approval still
                // emits `CreatureDestroyed` once.
                events.push(GameEvent::CreatureDestroyed {
                    object_id,
                    source_id,
                });
            }
            true
        }
        _ => false,
    }
}

/// Test/diagnostic wrapper: finalize the top staged owner in place.
#[cfg(test)]
pub(crate) fn finalize_staged_pending_outcome(
    state: &mut GameState,
    group_id: LogicalZoneChangeGroupId,
) -> bool {
    if state
        .active_batch_delivery()
        .is_none_or(|pending| pending.logical_zone_change_group.logical_group_id != group_id)
    {
        return false;
    }
    let Ok(Some(mut owner)) = state.resolution_stack.take_active_batch_delivery() else {
        return false;
    };
    let finalized = finalize_staged_pending_outcome_on(state, &mut owner, &mut Vec::new());
    state
        .resolution_stack
        .park_batch_owner(owner)
        .expect("staged batch re-parks its exact owner");
    finalized
}

/// CR 401.4 + CR 401.2: validate and store one batch-owned arrangement
/// permutation, then open the next prompt or deliver synchronously.
///
/// The eight parameters are all distinct semantic axes of one submission
/// (owner, member set, prefix count, split scope, arrangement, event sink).
/// Grouping any pair would fabricate a transient struct used only here and
/// hide a real axis at the call site.
#[allow(clippy::too_many_arguments)]
pub(crate) fn submit_staged_batch_arrangement(
    state: &mut GameState,
    group_id: LogicalZoneChangeGroupId,
    library_owner: PlayerId,
    cards: &[ObjectId],
    top_count: usize,
    scope: DigRestSplitScope,
    arrangement: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<(), String> {
    let run_start = events.len();
    if scope != DigRestSplitScope::OrderOnly {
        return Err("batch-owned arrangement must be answered by the library owner".to_string());
    }
    if top_count != 0 && top_count != arrangement.len() {
        return Err("batch-owned arrangement mixes Top and Bottom positions".to_string());
    }
    if arrangement.len() != cards.len() {
        return Err("batch-owned arrangement must list exactly the offered cards".to_string());
    }
    let offered: HashSet<ObjectId> = cards.iter().copied().collect();
    if offered.len() != cards.len() {
        return Err("batch-owned arrangement offer contains a duplicate card".to_string());
    }
    let mut seen = HashSet::new();
    for id in arrangement {
        if !seen.insert(*id) || !offered.contains(id) {
            return Err("batch-owned arrangement is not a permutation of the offer".to_string());
        }
    }
    if state
        .active_batch_delivery()
        .is_none_or(|pending| pending.logical_zone_change_group.logical_group_id != group_id)
    {
        return Err("batch-owned arrangement lost its staged batch".to_string());
    }
    let mut owner = state
        .resolution_stack
        .take_active_batch_delivery()
        .map_err(|error| format!("{error:?}"))?
        .ok_or_else(|| "batch-owned arrangement lost its staged frame".to_string())?;
    let boundary = state.resolution_stack.capture_child_boundary();
    let validated: Result<(usize, Vec<MassLibraryOrderMember>, bool), String> = (|| {
        let staged = owner
            .staged
            .as_ref()
            .ok_or_else(|| "batch-owned arrangement names an unstaged batch".to_string())?;
        if staged.stage != BatchDeliveryStage::Arranging {
            return Err("batch-owned arrangement is not taking submissions".to_string());
        }
        let index = staged.arrangement_cursor;
        let group = staged
            .arrangements
            .get(index)
            .ok_or_else(|| "batch-owned arrangement lost its cursor group".to_string())?;
        if group.status != StagedArrangementStatus::Offered {
            return Err("batch-owned arrangement group is not the live prompt".to_string());
        }
        if group.batch.owner != library_owner {
            return Err("batch-owned arrangement names another library owner".to_string());
        }
        if group
            .batch
            .members
            .iter()
            .map(|member| member.identity.object_id)
            .ne(cards.iter().copied())
        {
            return Err("batch-owned arrangement offer no longer matches the group".to_string());
        }
        for ordered in &group.batch.members {
            let live = state
                .objects
                .get(&ordered.identity.object_id)
                .map(ObjectIncarnationRef::from_object);
            if live != Some(ordered.identity) {
                return Err("batch-owned arrangement rebinds a stale incarnation".to_string());
            }
        }
        let mut submitted: Vec<MassLibraryOrderMember> = Vec::with_capacity(arrangement.len());
        for id in arrangement {
            let ordered = group
                .batch
                .members
                .iter()
                .find(|member| member.identity.object_id == *id)
                .expect("validated permutation member");
            submitted.push(ordered.clone());
        }
        let has_next = staged
            .arrangements
            .iter()
            .enumerate()
            .any(|(position, group)| {
                position > index && group.status == StagedArrangementStatus::Awaiting
            });
        Ok((index, submitted, has_next))
    })();
    let (index, submitted, has_next) = match validated {
        Ok(validated) => validated,
        Err(message) => {
            state.repark_batch_owner_below_children(owner, boundary);
            return Err(message);
        }
    };
    {
        let staged = owner.staged.as_mut().expect("validated staged payload");
        let group = staged
            .arrangements
            .get_mut(index)
            .expect("validated cursor group");
        group.batch.members = submitted;
        group.status = StagedArrangementStatus::Submitted;
        staged.arrangement_cursor = index + 1;
        if !has_next {
            staged.stage = BatchDeliveryStage::Delivering;
        }
    }
    if has_next {
        let _ = publish_next_staged_arrangement(state, &mut owner);
        state.repark_batch_owner_below_children(owner, boundary);
        return Ok(());
    }
    state.waiting_for = WaitingFor::Priority {
        player: state.active_player,
    };
    match run_staged_batch(state, &mut owner, events, run_start) {
        StagedStop::Delivered => {
            let deferred_events = owner.deferred_events.clone();
            settle_batch_owner(state, owner, deferred_events, events);
        }
        StagedStop::Paused | StagedStop::Arranging => {
            state.repark_batch_owner_below_children(owner, boundary);
        }
    }
    Ok(())
}

/// CR 800.4a: prune one abandoned staged member from the exact membership,
/// the prompt groups and the legacy compatibility projection. The frozen
/// announcement vector keeps its indices; an abandoned member is neither
/// consulted nor delivered.
pub(crate) fn prune_staged_member_for_player_left(
    pending: &mut PendingBatchDeliveries,
    identity: ObjectIncarnationRef,
) {
    let Some(staged) = pending.staged.as_mut() else {
        return;
    };
    let Some(index) = staged
        .members
        .iter()
        .position(|member| member.identity == identity)
    else {
        return;
    };
    if staged.asking == Some(identity) {
        staged.asking = None;
    }
    let owner = &mut staged.members[index];
    owner.approved_post_replacement = None;
    owner.state = StagedBatchMemberState::Abandoned;
    owner.approved_event = None;
    owner.pending_outcome = None;
    owner.terminal = None;
    owner.blocked = false;
    invalidate_staged_member_approval(owner);
    // CR 800.4a: a held live child whose own object survives stays with its
    // abandoned host and is still asked; the host's own decision does not.
    if owner
        .held_decision
        .as_ref()
        .is_some_and(|decision| decision.boundary.is_some())
    {
        owner.held_decision = None;
    }
    if index == staged.cursor {
        staged.cursor += 1;
    }
    let mut arrangements = std::mem::take(&mut staged.arrangements);
    for arrangement in &mut arrangements {
        arrangement.batch.members.retain(|member| {
            member.identity != identity && member.departing_permanent != Some(identity)
        });
        if arrangement.batch.members.len() < 2
            && matches!(
                arrangement.status,
                StagedArrangementStatus::Awaiting | StagedArrangementStatus::Offered
            )
        {
            arrangement.status = StagedArrangementStatus::Derived;
        }
    }
    arrangements.retain(|arrangement| !arrangement.batch.members.is_empty());
    staged.arrangements = arrangements;
    staged.arrangement_cursor = staged
        .arrangements
        .iter()
        .position(|arrangement| {
            !matches!(
                arrangement.status,
                StagedArrangementStatus::Derived | StagedArrangementStatus::Submitted
            )
        })
        .unwrap_or(staged.arrangements.len());
}

/// CR 800.4a: reconcile a staged batch after every departure sweep
/// and before the generic dead-actor repoint. Surviving groups advance, a
/// batch-owned prompt whose actor or group is gone is cleared, and a batch with
/// nothing left to deliver settles and runs its completion once. This seam also
/// reaches a staged owner buried below a top `PostReplacement` child; that case
/// mutates the owner in place (the child's own resume drains it) rather than
/// popping a frame it does not own.
/// Surviving replacement consultations are reconciled by the shared replacement
/// authority before this owner resumes; departure never silently approves/skips one.
pub(crate) fn reconcile_staged_batch_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<crate::game::engine_resolution_choices::DepartureSettlement, String> {
    // Capture exactly which staged frame owns this action — its
    // logical group and, when it is a linked component batch, the parent
    // boundary it captured. Every mutation below names that same frame; none of
    // them re-derives the owner from a census or from the nearest staged frame.
    let Some(identity) = state.resolution_stack.staged_owner_identity() else {
        return Ok(crate::game::engine_resolution_choices::DepartureSettlement::NotSettled);
    };
    let is_active_owner = state.active_batch_delivery().is_some_and(|pending| {
        pending.logical_zone_change_group.logical_group_id == identity.group
            && pending.component_delivery_parent == identity.component
    });
    if is_active_owner {
        let Ok(Some(mut owner)) = state.resolution_stack.take_active_batch_delivery() else {
            return Ok(crate::game::engine_resolution_choices::DepartureSettlement::NotSettled);
        };
        let boundary = state.resolution_stack.capture_child_boundary();
        // CR 800.4a: reconciliation may deliver surviving batch
        // members. If it settles, give settlement only that delivery segment,
        // not the departure sweep; otherwise append the segment and re-park.
        let mut batch_events = Vec::new();
        if reconcile_staged_owner(state, &mut owner, identity.group, &mut batch_events) {
            let deferred_events = std::mem::take(&mut owner.deferred_events);
            settle_batch_owner(state, owner, deferred_events, &mut batch_events);
            events.append(&mut batch_events);
            // CR 608.2m: the departure completed this instruction through the
            // typed settlement, so the resolving spell keeps its owed final
            // part instead of being retired as an unanswered question.
            return Ok(crate::game::engine_resolution_choices::DepartureSettlement::Settled);
        }
        events.append(&mut batch_events);
        state.repark_batch_owner_below_children(owner, boundary);
        return Ok(crate::game::engine_resolution_choices::DepartureSettlement::NotSettled);
    }

    // CR 730.3 + CR 616.1: a component child still owes the parent's exact
    // delivery outcome. Even if departure canceled the child's current
    // choice, the child must drain and hand back before the parent advances.
    if state.active_batch_delivery().is_some_and(|child| {
        child
            .component_delivery_parent
            .as_ref()
            .is_some_and(|link| link.parent_group_id == identity.group)
    }) {
        return Ok(crate::game::engine_resolution_choices::DepartureSettlement::NotSettled);
    }

    // Read the buried owner without modifying its live child or handback.
    let Some(mut owner) = state
        .resolution_stack
        .staged_batch_owner(&identity)
        .cloned()
    else {
        return Ok(crate::game::engine_resolution_choices::DepartureSettlement::NotSettled);
    };
    let run_start = events.len();
    let settle = reconcile_staged_owner(state, &mut owner, identity.group, events);
    // A buried owner cannot be popped here: the child frame owns the stack.
    // All abandoned slots were already recorded by the departure sweep, so the
    // batch is coherent; the child's resume reaches `BatchDelivery` and settles
    // it through the ordinary drain. A run that delivered here is held on the
    // owner for that settlement, exactly as a pausing run parks itself.
    if settle {
        let approval_end = events.len();
        park_staged_run_events(state, &mut owner, events, run_start, approval_end);
    }
    state
        .resolution_stack
        .visit_staged_batch_owner_mut(&identity, |pending| *pending = owner);
    // A buried owner is not settled here: the child frame owns the stack, so
    // its own resume performs the settlement and the owed final part is still
    // outstanding for the ordinary convergence.
    Ok(crate::game::engine_resolution_choices::DepartureSettlement::NotSettled)
}

/// CR 800.4a + CR 800.4h + CR 616.1: after a departure, the held decisions
/// that no longer stand: the event can no longer happen, the chooser left, or
/// the candidates, chooser or pre-entry terms changed
/// (`pending_replacement_needs_reconsult`, `held_entry_prompt_is_current`).
/// The caller settles each through [`reconsult_held_decision`] once the
/// published decision is held; the others keep their decision. The published
/// decision was already settled by the departure's own replacement authority.
fn settle_held_decisions_after_departure(
    state: &mut GameState,
    owner: &PendingBatchDeliveries,
) -> (HeldDepartureSettlement, Vec<usize>) {
    let mut fallen = Vec::new();
    let Some(staged) = owner.staged.as_ref() else {
        return (HeldDepartureSettlement::Unchanged, fallen);
    };
    if staged.stage != BatchDeliveryStage::Approving {
        return (HeldDepartureSettlement::Unchanged, fallen);
    }
    let published = state.pending_replacement.take();
    for (index, member) in staged.members.iter().enumerate() {
        let Some(decision) = member.held_decision.as_deref() else {
            continue;
        };
        if held_decision_is_void(state, member) || !held_decision_stands(state, decision) {
            fallen.push(index);
        }
    }
    state.pending_replacement = published;
    let settlement = if fallen.is_empty() {
        HeldDepartureSettlement::Unchanged
    } else {
        HeldDepartureSettlement::Reconsulting
    };
    (settlement, fallen)
}

/// Whether a departure left any held decision to be consulted again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeldDepartureSettlement {
    Unchanged,
    Reconsulting,
}

/// CR 101.4 + CR 800.4a: after a departure, the published decision is held
/// again and the scheduler asks in order when a held decision's chooser is now
/// earlier in APNAP order, or when a held decision is consulted again (its new
/// chooser may be). Only a decision whose drain is not on the stack can be
/// held here.
fn demote_published_after_departure(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    settlement: HeldDepartureSettlement,
) {
    let Some(index) = staged_asking_index(owner) else {
        return;
    };
    let Some(published_chooser) = (match &state.waiting_for {
        WaitingFor::ReplacementChoice { player, .. }
        | WaitingFor::EntryControllerChoice { player, .. } => Some(*player),
        _ => None,
    }) else {
        return;
    };
    if matches!(
        state.resolution_stack.iter().last(),
        Some(crate::types::resolution::ResolutionFrame::PostReplacement(
            _
        ))
    ) {
        return;
    }
    let apnap = crate::game::players::apnap_order(state);
    let rank = |player: PlayerId| {
        apnap
            .iter()
            .position(|seat| *seat == player)
            .unwrap_or(usize::MAX)
    };
    let earlier_held = owner.staged.as_ref().is_some_and(|staged| {
        staged.members.iter().any(|member| {
            member
                .held_decision
                .as_ref()
                .is_some_and(|decision| rank(decision.chooser) < rank(published_chooser))
        })
    });
    if !earlier_held && settlement == HeldDepartureSettlement::Unchanged {
        return;
    }
    let kind = if owner.paused_current.is_some() {
        ParkedDecisionKind::Own
    } else {
        ParkedDecisionKind::LiveChild
    };
    let point = state.resolution_stack.consult_drain_point();
    if hold_parked_decision(state, owner, index, point, kind) {
        release_staged_asking(owner, index);
    }
}

/// Shared reconcile of one staged owner (top or buried). Returns whether the
/// batch has nothing left and must settle.
fn reconcile_staged_owner(
    state: &mut GameState,
    owner: &mut PendingBatchDeliveries,
    group_id: LogicalZoneChangeGroupId,
    events: &mut Vec<GameEvent>,
) -> bool {
    let (settlement, fallen) = settle_held_decisions_after_departure(state, owner);
    demote_published_after_departure(state, owner, settlement);
    sync_staged_requests(owner);
    let prompt_group = match &state.waiting_for {
        WaitingFor::DigRestSplitChoice {
            completion: Some(LibraryPlacementContinuation::ApprovedBatch { logical_group_id }),
            ..
        } => Some(*logical_group_id),
        _ => None,
    };
    if prompt_group == Some(group_id) {
        let actor_alive = matches!(
            &state.waiting_for,
            WaitingFor::DigRestSplitChoice { player, .. }
                if crate::game::players::is_alive(state, *player)
        );
        let group_still_valid = owner.staged.as_ref().is_some_and(|staged| {
            staged.stage == BatchDeliveryStage::Arranging
                && staged
                    .arrangements
                    .get(staged.arrangement_cursor)
                    .is_some_and(|arrangement| {
                        arrangement.status == StagedArrangementStatus::Offered
                    })
        });
        if actor_alive && group_still_valid {
            return false;
        }
        state.waiting_for = WaitingFor::Priority {
            player: state.active_player,
        };
    }
    // CR 800.4a + CR 805.6: recompute eligible heads after a departure.
    if matches!(
        state.waiting_for,
        WaitingFor::NamedChoice {
            choice_type: crate::types::ability::ChoiceType::Player { .. },
            source: None,
            ..
        }
    ) && owner
        .staged
        .as_ref()
        .is_some_and(staged_discard_replacement_order_candidate)
    {
        state.waiting_for = WaitingFor::Priority {
            player: state.active_player,
        };
    }
    // CR 101.4c + CR 101.4d: this batch's selection prompt (only an approving
    // batch with no asking member raises one) stays while its chooser and
    // every offered decision remain and no held decision is consulted again;
    // otherwise the scheduler asks again, since a new consultation's chooser
    // may be earlier in APNAP order than the prompt's.
    if let WaitingFor::ReplacementDecisionOrder { player, objects } = &state.waiting_for {
        let held_subjects: Vec<ObjectId> = owner
            .staged
            .as_ref()
            .map(|staged| {
                staged
                    .members
                    .iter()
                    .filter_map(|member| {
                        let decision = member.held_decision.as_ref()?;
                        (decision.chooser == *player).then(|| {
                            decision_subject(&decision.pending).unwrap_or(member.identity.object_id)
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let ours = owner.staged.as_ref().is_some_and(|staged| {
            staged.stage == BatchDeliveryStage::Approving && staged.asking.is_none()
        });
        if ours {
            if settlement == HeldDepartureSettlement::Unchanged
                && crate::game::players::is_alive(state, *player)
                && objects.iter().all(|object| held_subjects.contains(object))
            {
                return false;
            }
            state.waiting_for = WaitingFor::Priority {
                player: state.active_player,
            };
        }
    }

    // CR 616.1: the fallen decisions, each consulted again in place. What
    // that delivers belongs to this owner's run.
    let run_start = events.len();
    for index in fallen {
        reconsult_held_decision(state, owner, index, events);
    }
    let live = owner.staged.as_ref().is_some_and(|staged| {
        staged.members.iter().any(|member| {
            member.held_decision.is_some()
                || matches!(
                    member.state,
                    StagedBatchMemberState::Unconsulted
                        | StagedBatchMemberState::OuterConsulting
                        | StagedBatchMemberState::InnerConsulting
                        | StagedBatchMemberState::Approved
                        | StagedBatchMemberState::PreventedWithChild
                )
        })
    });
    if !live {
        return true;
    }
    if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
        if events.len() > run_start {
            let approval_end = events.len();
            park_staged_run_events(state, owner, events, run_start, approval_end);
        }
        return false;
    }
    run_staged_batch(state, owner, events, run_start) == StagedStop::Delivered
}

/// Record every staged member's terminal into its logical slot before the
/// group's final collection. `Moved` is recorded by `append_delivery_events`
/// from the actual `ZoneChanged`; a slot that already carries a terminal (a
/// resumed delivery pause) is never recorded twice.
/// CR 603.10a: finalize each staged member's battlefield slot from what
/// actually happened. A member whose object moved inside this logical action
/// (its occurrence is in the final segment, or was retained at an earlier
/// pause) is finalized by that occurrence, never by the staged `Remained` or
/// `Preempted` record; only a still-pending slot with no occurrence takes the
/// staged terminal. Members with no battlefield slot have nothing to record.
fn record_staged_terminals_for_settlement<'e>(
    pending: &mut PendingBatchDeliveries,
    final_events: impl IntoIterator<Item = &'e GameEvent>,
) {
    let Some(staged) = pending.staged.as_ref() else {
        return;
    };
    let occurred: HashSet<ObjectIncarnationRef> = final_events
        .into_iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged { record, .. } => record
                .trigger_source_context()
                .map(|context| context.identity.reference),
            _ => None,
        })
        .collect();
    let terminals: Vec<(ObjectIncarnationRef, Option<ZoneMoveCompletion>)> = staged
        .members
        .iter()
        .filter_map(|member| match (member.state, member.terminal) {
            (_, Some(terminal)) => Some((member.identity, Some(terminal))),
            // CR 400.7: preempted before consultation.
            (StagedBatchMemberState::Abandoned, None) => Some((member.identity, None)),
            _ => None,
        })
        .collect();
    let group = &mut pending.logical_zone_change_group;
    for (identity, terminal) in terminals {
        let Some(index) = group
            .prospective_battlefield_members
            .iter()
            .position(|candidate| candidate.identity == identity)
        else {
            continue;
        };
        if !matches!(
            group.terminal_outcomes[index],
            crate::types::game_state::LogicalZoneChangeTerminalOutcome::Pending
        ) || occurred.contains(&identity)
        {
            continue;
        }
        match terminal {
            Some(terminal) => group.record_delivery_completion(identity.object_id, terminal),
            None => group.record_preempted(identity),
        }
        .expect("staged settlement records a pending terminal");
    }
}

/// CR 603.10a + CR 616.1: settle one batch owner exactly once. Extracted from
/// the drain's `Done` body so the staged and legacy paths share it.
fn settle_batch_owner(
    state: &mut GameState,
    mut pending: PendingBatchDeliveries,
    mut deferred_events: Vec<GameEvent>,
    events: &mut Vec<GameEvent>,
) {
    let component_delivery_parent = pending.component_delivery_parent.clone();
    let paused_current = pending.paused_current.clone();
    let completion = pending.completion.clone();
    let state_based_deaths = is_state_based_death_batch(&pending);
    let retain_only_state_based = state_based_deaths && state.delayed_triggers.is_empty();
    record_staged_terminals_for_settlement(
        &mut pending,
        deferred_events.iter().chain(events.iter()),
    );
    // ChangeZone's simultaneous entry effects require a whole-entry-group
    // handoff. Destroy instead leaves each replacement-created entry to the
    // ordinary instruction-aware collector while retaining its departures.
    let collector = match completion.as_ref() {
        Some(BatchCompletion::ChangeZonePopulationSettled { tail, .. }) => {
            let action_events: Vec<GameEvent> = deferred_events
                .iter()
                .chain(events.iter())
                .cloned()
                .collect();
            tail.entry_collector.within_action(
                &pending.logical_zone_change_group,
                std::iter::empty(),
                &action_events,
            )
        }
        Some(
            BatchCompletion::DestroyPopulationSettled { .. }
            | BatchCompletion::DestroyEventsOnlySettled,
        ) => crate::game::triggers::EntryOccurrenceCollector::AfterSimultaneousEntryEffects,
        _ => crate::game::triggers::EntryOccurrenceCollector::Owner,
    };
    // CR 730.3 + CR 603.2c: a component batch that delivers for an announcing
    // owner leaves its events in that owner's slice; the owner collects the one
    // departure once. Only an unowned batch is its own collector.
    if component_delivery_parent.is_none() {
        if retain_only_state_based {
            crate::game::triggers::append_and_collect_logical_zone_trigger_segment_for(
                state,
                &mut pending.logical_zone_change_group,
                events,
                crate::game::triggers::EntryOccurrenceCollector::RetainOnly,
            )
            .expect("retain-only SBA settlement records every occurrence");
        } else {
            if state_based_deaths && !deferred_events.is_empty() {
                crate::game::triggers::collect_retained_logical_zone_trigger_segment_for(
                    state,
                    &pending.logical_zone_change_group,
                    &deferred_events,
                    collector,
                )
                .expect("retained SBA segments collect their own triggers once");
            }
            crate::game::triggers::complete_logical_zone_trigger_collection_for(
                state,
                &mut pending.logical_zone_change_group,
                events,
                collector,
            )
            .expect("completed staged batch owns every terminal zone-change outcome");
            crate::game::triggers::sync_logical_zone_change_simultaneity_stamps(
                &pending.logical_zone_change_group,
                &mut deferred_events,
            );
        }
    } else {
        pending
            .logical_zone_change_group
            .append_delivery_events(events)
            .expect("handed-back component batch retains its final segment");
    }
    deferred_events.append(events);
    if let Some(source) = staged_effect_discard_source(&pending) {
        crate::game::effects::finalize_staged_effect_discards(
            state,
            source,
            &mut deferred_events,
            0,
        );
    }
    events.append(&mut deferred_events);
    if retain_only_state_based {
        crate::game::triggers::sync_logical_zone_change_simultaneity_stamps(
            &pending.logical_zone_change_group,
            events,
        );
    }
    // CR 603.10a: SBA and scalar merged destruction are sole event-time
    // collectors, including installed delayed watchers under pre-event suppressors.
    let single_merged_destroy = pending
        .staged
        .as_ref()
        .is_some_and(|staged| staged.members.len() == 1)
        && matches!(
            completion.as_ref(),
            Some(
                BatchCompletion::DestroyPopulationSettled { .. }
                    | BatchCompletion::DestroyEventsOnlySettled
            )
        )
        && pending.staged.as_ref().is_some_and(|staged| {
            let members: HashSet<_> = staged
                .members
                .iter()
                .map(|member| member.identity.object_id)
                .collect();
            staged
                .members
                .iter()
                .any(|member| member.merged_departure.is_some())
                || events.iter().any(|event| match event {
                    GameEvent::ZoneChanged {
                        object_id,
                        from: None,
                        ..
                    } => state
                        .objects
                        .get(object_id)
                        .and_then(|object| object.split_from_merge_survivor)
                        .is_some_and(|survivor| members.contains(&survivor.object_id)),
                    _ => false,
                })
        });
    let consumed_scope = match completion.as_ref() {
        Some(BatchCompletion::StateBasedDestroyPopulationSettled { .. }) => {
            crate::game::triggers::ConsumedTriggerEventScope::AllCollectors
        }
        Some(
            BatchCompletion::DestroyPopulationSettled { .. }
            | BatchCompletion::DestroyEventsOnlySettled,
        ) if single_merged_destroy => {
            crate::game::triggers::ConsumedTriggerEventScope::AllCollectors
        }
        Some(
            BatchCompletion::ChangeZonePopulationSettled { .. }
            | BatchCompletion::DestroyPopulationSettled { .. }
            | BatchCompletion::DestroyEventsOnlySettled,
        ) => crate::game::triggers::ConsumedTriggerEventScope::OrdinaryCollectorsOnly,
        None
        | Some(
            BatchCompletion::CounterDelivery { .. }
            | BatchCompletion::RecordInstructionZoneResult { .. }
            | BatchCompletion::ReturnAsAuraNoTargetComplete { .. }
            | BatchCompletion::ExploreLandDeliveryComplete { .. }
            | BatchCompletion::CloakExileDeliveryComplete { .. }
            | BatchCompletion::ExileFaceDownPileDeliveryComplete { .. }
            | BatchCompletion::ExileFaceDownPileReturnComplete { .. }
            | BatchCompletion::CastFromZoneExileDeliveryComplete { .. }
            | BatchCompletion::CascadeExileLoopComplete { .. }
            | BatchCompletion::TopCardContestRoundComplete { .. }
            | BatchCompletion::CascadeBottomComplete { .. }
            | BatchCompletion::RippleTerminalComplete { .. }
            | BatchCompletion::DiscoverBottomComplete { .. }
            | BatchCompletion::DiscoverPlacementComplete { .. }
            | BatchCompletion::DiscoverDeclined { .. }
            | BatchCompletion::ResolutionCastRejectedToHand { .. }
            | BatchCompletion::DiscoverDeclinedComplete { .. }
            | BatchCompletion::ResolutionCastRejectionComplete { .. }
            | BatchCompletion::PutOnTopComplete { .. }
            | BatchCompletion::TopOrBottomComplete { .. }
            | BatchCompletion::EffectZonePutAtLibraryPositionComplete { .. }
            | BatchCompletion::ForEachCategoryExileComplete { .. }
            | BatchCompletion::DrawnThisTurnTopdeckComplete { .. }
            | BatchCompletion::SurveilKeepOnTop { .. }
            | BatchCompletion::ManifestDreadCleanup { .. }
            | BatchCompletion::RevealRestPile { .. }
            | BatchCompletion::DigMassPutAllRestComplete { .. }
            | BatchCompletion::DigMassPutAllComplete { .. }
            | BatchCompletion::DigPriorLookRestComplete { .. }
            | BatchCompletion::RemoveExileLinks { .. }
            | BatchCompletion::NinjutsuPlacement { .. }
            | BatchCompletion::AttractionOpenRemainder { .. }
            | BatchCompletion::ContraptionAssembleRemainder { .. }
            | BatchCompletion::LibrarySearchDeliverySettled { .. }
            | BatchCompletion::SearchPartitionPrimaryDelivered { .. }
            | BatchCompletion::SearchFoundZoneDelivery { .. }
            | BatchCompletion::MeldExile { .. }
            | BatchCompletion::MeldEntry { .. }
            | BatchCompletion::MeldRedirect { .. }
            | BatchCompletion::MilledDeliveryComplete { .. }
            | BatchCompletion::HordeMillFromLossDeliveryComplete { .. },
        ) => crate::game::triggers::ConsumedTriggerEventScope::AllCollectors,
    };
    if component_delivery_parent.is_none() && !retain_only_state_based {
        let delayed_handoff = if single_merged_destroy || state_based_deaths {
            crate::game::triggers::DelayedDepartureHandoff::AllWatchers
        } else {
            crate::game::triggers::DelayedDepartureHandoff::PinnedOnly
        };
        crate::game::triggers::mark_logical_zone_events_consumed_before_priority_for(
            state,
            &pending.logical_zone_change_group,
            events,
            collector,
            consumed_scope,
            delayed_handoff,
        );
    }
    if let Some(link) = component_delivery_parent.as_ref() {
        hand_back_component_departure(state, link, &pending.logical_zone_change_group);
    }
    // CR 701.20d + CR 616.1: every member of this library placement is now in place, so
    // the whole-library reorder it performed settles before the completion (reveal-marker
    // cleanup / continuation) runs.
    if let Some(library_reorder) = pending.library_reorder.take() {
        library_reorder.finish(state);
    }
    if let (Some(_), Some(audiences)) = (
        paused_current.as_ref(),
        completion
            .as_ref()
            .and_then(|completion| completion.hidden_search_audiences()),
    ) {
        for entry in audiences {
            state.record_completed_hidden_search_audience(entry.identity, &entry.audience);
        }
    }
    let staged_members: Vec<StagedBatchMember> = pending
        .staged
        .as_ref()
        .map(|staged| staged.members.clone())
        .unwrap_or_default();
    // CR 608.2c: the typed completion IS the family authority — a
    // `ChangeZonePopulationSettled` tail is carried only by the ChangeZone
    // family, and every such batch carries one.
    if let Some(mut completion) = completion {
        if let BatchCompletion::DestroyPopulationSettled {
            pending_return_result_producer: Some((occurrence_id, result_id)),
            ..
        } = &completion
        {
            // CR 400.7j + CR 614.6 + CR 730.3c/e: publish the actual arrivals
            // before the following instruction reads them. A merged permanent
            // can produce component arrivals with a different destination.
            let group = &pending.logical_zone_change_group;
            let mut records = crate::types::game_state::settled_logical_zone_change_records(group);
            let announced_successors: HashSet<_> = records
                .iter()
                .filter_map(|record| record.recorded_zone_change_successor())
                .collect();
            records.extend(
                group
                    .all_origin_occurrences
                    .iter()
                    .filter_map(|occurrence| {
                        let GameEvent::ZoneChanged { record, .. } = &occurrence.event else {
                            return None;
                        };
                        let successor = record.recorded_zone_change_successor()?;
                        let object = state.objects.get(&successor.object_id)?;
                        let survivor = object.split_from_merge_survivor?;
                        (record.from_zone.is_none()
                            && !announced_successors.contains(&successor)
                            && announced_successors.contains(&survivor)
                            && object.incarnation == successor.incarnation
                            && object.zone == record.to_zone)
                            .then(|| (**record).clone())
                    }),
            );
            crate::game::effects::publish_return_result(state, *occurrence_id, *result_id, records)
                .expect("destroy publishes to its retained occurrence exactly once");
        }
        crate::types::game_state::settle_batch_delivery_outcome(
            &mut completion,
            state,
            &pending.logical_zone_change_group,
            &staged_members,
        );
        if let BatchCompletion::ChangeZonePopulationSettled { settled, .. } = &completion {
            // CR 608.2c + CR 400.7j: settle the parked rider from this batch's
            // exact member terminals before its continuation can resume.
            let group = &pending.logical_zone_change_group;
            let _ = state.take_change_zone_batch_marker(group.logical_group_id);
            crate::game::effects::settle_forwarded_zone_result(
                state,
                group,
                settled.as_ref().map(|facts| facts.records.as_slice()),
            );
        }
        let _ = run_batch_completion(state, completion, events);
    }
    // CR 730.3 + CR 608.2c: the announcing owner resumes its own tail in this
    // same drain — a batch's remaining members, or a ChangeZone iteration and
    // the instructions after it.
    if component_delivery_parent.is_some()
        && matches!(state.waiting_for, WaitingFor::Priority { .. })
    {
        crate::game::effects::resume_resolution_frames(state, events);
    }
}

/// CR 603.10a + CR 616.1: Park the undelivered batch tail so the resume path
/// can finish it. New saves serialize every request's complete heterogeneous
/// context. The legacy uniform projection remains populated for old-save wire
/// compatibility but is not authoritative for newly parked actions.
/// `member_stack_start` is where the paused member's child stack begins.
fn stash_batch_tail(
    state: &mut GameState,
    logical_zone_change_group: LogicalZoneChangeGroup,
    tail: Vec<ZoneMoveRequest>,
    destination: Zone,
    paused_current: Option<PendingZoneChangeDelivery>,
    member_stack_start: crate::types::resolution::ChildStackDepth,
    parking: BatchDeliveryParking,
) -> crate::types::game_state::ParkedBatchOwner {
    let source_id = tail
        .first()
        .and_then(|first| first.source().filter(|&source| source != first.object_id));
    let enter_tapped = tail
        .first()
        .map_or(EtbTapState::Unspecified, |first| first.mods.enter_tapped);
    let exile_tracking = tail
        .first()
        .map_or(ZoneDeliveryExileTracking::None, |first| {
            first.exile_links.tracking
        });
    let library_placement = tail.first().and_then(|first| first.placement.clone());
    let replacement_applied = tail
        .first()
        .map_or_else(HashSet::new, |first| first.replacement_applied.clone());
    let remaining = tail.iter().map(|request| request.object_id).collect();
    let requests = tail
        .into_iter()
        .map(ZoneMoveRequest::into_pending)
        .collect();
    let pending = PendingBatchDeliveries {
        component_delivery_parent: None,
        library_reorder: None,
        logical_zone_change_group,
        paused_current,
        remaining,
        destination,
        source_id,
        enter_tapped,
        exile_tracking,
        library_placement,
        replacement_applied,
        // The post-loop cleanup (if any) is attached by the batch caller after
        // it observes the `NeedsChoice`; `move_objects_simultaneously` itself
        // has no completion to stash.
        completion: None,
        requests,
        attempted: Vec::new(),
        zone_change_record_start: state.zone_changes_this_turn.len(),
        deferred_events: Vec::new(),
        staged: None,
        // Checked reparking transfers the original snapshot after validating
        // the replacement pause, never through a stale installed-pause read.
        pre_entry_battlefield: None,
    };
    let owner = match parking {
        BatchDeliveryParking::NewChild => state
            .resolution_stack
            .park_batch_owner_for_paused_member(pending, member_stack_start)
            .expect("new batch parks below its explicitly delegated child"),
        BatchDeliveryParking::ReparkOwner(owner) => {
            state
                .resolution_stack
                .repark_retained_batch_owner(pending, &owner)
                .expect("re-paused batch delivery must retain its owner frame");
            owner
        }
    };
    crate::types::game_state::ParkedBatchOwner(owner)
}

/// Captures the pre-delivery identity and the proposed event a batch member is
/// about to attempt. Replacement pauses overwrite this with the authoritative
/// parked `PendingReplacement` event; Aura/copy-target pauses retain this
/// request-derived event because their prompt is surfaced after delivery.
fn anticipated_zone_change_delivery(
    state: &GameState,
    request: &ZoneMoveRequest,
) -> Option<PendingZoneChangeDelivery> {
    let object = state.objects.get(&request.object_id)?;
    // CR 701.20b + CR 400.6: In-library reorders are not moves between zones;
    // they construct no zone-change proposal.
    if object.zone == Zone::Library && request.to == Zone::Library {
        return None;
    }
    let mut expected_event =
        ProposedEvent::zone_change(request.object_id, object.zone, request.to, request.source());
    if let ProposedEvent::ZoneChange {
        enter_tapped,
        enters_attacking,
        enter_transformed,
        controller_override,
        enter_with_counters,
        face_down_profile,
        face_down_in_exile,
        chain_referent,
        attach_to,
        performed_by,
        ownership_actor,
        library_shuffle,
        applied,
        ..
    } = &mut expected_event
    {
        *library_shuffle = request.library_shuffle;
        *performed_by = request.mods.performed_by;
        *ownership_actor = request.mods.ownership_actor.into();
        *enter_tapped = request.mods.enter_tapped;
        *enters_attacking = request.mods.enters_attacking;
        *enter_transformed = request.mods.enter_transformed;
        *controller_override = request.mods.controller_override;
        *enter_with_counters = request.mods.enter_with_counters.clone();
        *face_down_profile = request.mods.face_down_profile.clone().map(Box::new);
        *face_down_in_exile = request.face_down_in_exile;
        *chain_referent = request.mods.chain_referent;
        *attach_to = request.mods.attach_to;
        *applied = request.replacement_applied.clone();
    }
    Some(PendingZoneChangeDelivery::new(
        crate::types::identifiers::ObjectIncarnationRef::from_object(object),
        expected_event,
    ))
}

/// CR 616.1 + CR 303.4f: a resumed batch member whose delivery parked on its
/// Aura host choice hands its action's events to the active batch owner, as
/// [`drain_pending_batch_deliveries`] does first for a member resumed without
/// one, and as a member's unprompted host pause does in
/// `deliver_simultaneous_batch`. The host answer's drain then continues that
/// owner, and its settlement publishes the members' events in processing
/// order. Trigger collection is unchanged:
/// it reads the paused member's retained delivery, not this stream. With no
/// active owner (a lone entry) the events stay with the action.
pub(crate) fn defer_resumed_member_events_to_batch_owner(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) {
    if let Some(owner) = state.active_batch_delivery_mut() {
        owner.deferred_events.append(events);
    }
}

/// CR 603.10a + CR 616.1: Resume a parked batch-delivery tail after the
/// per-object replacement choice that paused it resolved (and its object's
/// chosen event delivered). Re-parks — leaving `state.waiting_for` set — when
/// the next object surfaces its own prompt. Rebuilds each tail request from its
/// exact serialized context so heterogeneous destinations, causes, entry mods,
/// exile links, and placements all match the original action.
///
/// RE-PAUSE CONTRACT (the explicit guarantee for "a LATER item in the same batch
/// parks after the first one already parked and was resumed"): everything a batch
/// needs to finish identically across an arbitrary number of sequential parks is
/// held in the active `BatchDelivery` frame — not in the resuming caller — so
/// each resume updates that exact owner in place by logical group identity:
///   * the **undelivered tail** (`remaining`) — `deliver_batch` re-stashes the
///     still-undelivered suffix on every re-park, so no object is ever dropped;
///   * the **exact request context** (`requests`) — every undelivered request
///     retains its own destination, cause, entry mods, placement, exile links,
///     and applied replacements;
///   * the **post-loop `completion`** — taken out here, then re-attached via
///     the checked owner on the `NeedsChoice` arm, so it survives the second
///     pause boundary and still runs
///     EXACTLY ONCE, the moment the final tail empties (never early, never
///     twice).
///
/// Because all of this lives on the parked record (not in `route_rest_partition`
/// or any synchronous caller frame), a second, third, … park is just another
/// `deliver_batch` → update-owner cycle. The contract is pinned by
/// `mill_double_redirect_choice_continuation` (two sequential parks, no
/// completion) and `surveil_rest_pile_redirect_continuation` (two sequential
/// parks WITH a completion that must fire once after the second park drains).
///
/// CLASSIFICATION CONTRACT (issue #10431): the resumed segment's
/// `terminal_completion` is recorded by the resume seam
/// (`engine_replacement::handle_replacement_choice_inner`) before either
/// terminal, so a delivery that parks again in its own tail (ETB counter
/// ordering, entering-attacker choice) is still classified `Moved` here. `None`
/// at this point means the delivery never reached a terminal decision and is a
/// contract violation, not a state this function may paper over.
pub(crate) fn drain_pending_batch_deliveries(state: &mut GameState, events: &mut Vec<GameEvent>) {
    let Some(pending) = state.active_batch_delivery().cloned() else {
        return;
    };
    if let Some(paused_current) = &pending.paused_current {
        // CR 508.4 + CR 603.6d: take the seat before custody removes the
        // parked entry. A defender prompt leaves this same batch installed;
        // the next resume finds the seat already taken.
        let owed = crate::game::engine_replacement::take_owed_entry_attack_seat(
            state,
            &paused_current.delivery_events,
        );
        if let Some(player) = seat_owed_entry_attacker(state, owed) {
            replacement::park_waiting_for(state, player);
            return;
        }
        // The logical owner collects the ordinary triggers from the retained
        // occurrence; custody runs its delayed half against the realized entry.
        crate::game::engine_replacement::take_entry_continuation_custody(
            state,
            &paused_current.delivery_events,
        );
    }
    if pending.staged.is_some() {
        drain_staged_batch(state, pending, events);
        return;
    }
    let PendingBatchDeliveries {
        component_delivery_parent,
        mut logical_zone_change_group,
        paused_current,
        remaining,
        destination,
        source_id,
        enter_tapped,
        exile_tracking,
        library_placement,
        library_reorder,
        completion,
        replacement_applied,
        requests,
        attempted,
        zone_change_record_start,
        mut deferred_events,
        staged: _,
        pre_entry_battlefield: _,
    } = pending;
    deferred_events.append(events);
    let attempted = if attempted.is_empty() {
        remaining.clone()
    } else {
        attempted
    };
    let reqs: Vec<ZoneMoveRequest> = if requests.is_empty() {
        remaining
            .into_iter()
            .map(|obj_id| {
                let mut req =
                    ZoneMoveRequest::effect(obj_id, destination, source_id.unwrap_or(obj_id));
                req.mods.enter_tapped = enter_tapped;
                req.exile_links.tracking = exile_tracking;
                if let Some(position) = library_placement.clone() {
                    req = req.at_library_position(position);
                }
                req.replacement_applied = replacement_applied.clone();
                req
            })
            .collect()
    } else {
        requests
            .into_iter()
            .map(ZoneMoveRequest::from_pending)
            .collect()
    };
    if let Some(ref paused_current) = paused_current {
        retain_batch_segment(
            state,
            &mut logical_zone_change_group,
            &paused_current.delivery_events,
            component_delivery_parent.as_ref(),
            crate::game::triggers::EntryOccurrenceCollector::Owner,
        )
        .expect("resumed batch retains its exact paused delivery");
        // CR 603.10a + CR 616.1: the resumed segment's terminal outcome was
        // recorded by the resume seam before either terminal; a delivery that
        // parks again in its own tail is still classified `Moved` here. `None`
        // means the delivery never reached a terminal decision — a contract
        // violation, never a fallback (settlement would leave the member
        // `Pending`).
        let terminal_completion = paused_current.terminal_completion.unwrap_or_else(|| {
            panic!(
                "resumed batch member {} (incarnation {}) has no terminal completion ({} retained delivery events)",
                paused_current.member.object_id.0,
                paused_current.member.incarnation,
                paused_current.delivery_events.len()
            )
        });
        logical_zone_change_group
            .record_delivery_completion(paused_current.member.object_id, terminal_completion)
            .expect("resumed batch member records its exact terminal outcome");
    }
    let group_id = logical_zone_change_group.logical_group_id;
    let owner = state
        .resolution_stack
        .capture_retained_batch_owner(group_id)
        .expect("resumed batch captures its active owner before delivery");
    let mut completion = completion;
    match deliver_batch(
        state,
        reqs,
        logical_zone_change_group,
        BatchDeliveryParking::ReparkOwner(owner),
        None,
        None,
        &mut completion,
        component_delivery_parent.as_ref(),
        events,
    ) {
        BatchDeliveryResult::Done(logical_zone_change_group) => {
            state
                .resolution_stack
                .take_active_batch_delivery()
                .expect("settled batch delivery must own the active frame")
                .expect("settled batch delivery frame must exist");
            let settled = PendingBatchDeliveries {
                component_delivery_parent,
                logical_zone_change_group: *logical_zone_change_group,
                paused_current,
                remaining: Vec::new(),
                destination,
                source_id,
                enter_tapped,
                exile_tracking,
                library_placement,
                library_reorder,
                completion,
                replacement_applied,
                requests: Vec::new(),
                attempted,
                zone_change_record_start,
                deferred_events: Vec::new(),
                staged: None,
                pre_entry_battlefield: None,
            };
            settle_batch_owner(state, settled, deferred_events, events);
        }
        BatchDeliveryResult::NeedsChoice(parked) => {
            // `deliver_batch` already re-parked the exact same owner,
            // including a pause on its final member. Re-attach only the
            // completion and external output; never replace that owner.
            let reparking = parked_batch_record(state, parked);
            reparking.component_delivery_parent = component_delivery_parent;
            reparking.completion = completion;
            // CR 701.20d + CR 616.1: the re-parked tail still owes the library
            // reorder this instruction performs.
            reparking.library_reorder = library_reorder;
            reparking.attempted = attempted;
            reparking.zone_change_record_start = zone_change_record_start;
            deferred_events.append(events);
            reparking.deferred_events = deferred_events;
        }
    }
}

/// CR 616.1: drain one staged batch by its current stage. The
/// owner is taken off the stack for the run and re-parked only if the batch
/// pauses; delivering while its frame were installed would let a delivery
/// child bury it.
fn drain_staged_batch(
    state: &mut GameState,
    pending: PendingBatchDeliveries,
    events: &mut Vec<GameEvent>,
) {
    let group_id = pending.logical_zone_change_group.logical_group_id;
    if state
        .active_batch_delivery()
        .is_none_or(|active| active.logical_zone_change_group.logical_group_id != group_id)
    {
        return;
    }
    let Ok(Some(mut owner)) = state.resolution_stack.take_active_batch_delivery() else {
        return;
    };
    // The boundary the detached owner left behind: a delivery child raised by
    // the run belongs above it, so the owner must be inserted back below that
    // child (and above its ChangeZone marker).
    let repark_boundary = state.resolution_stack.capture_child_boundary();
    let collector = staged_segment_collector(&owner);
    // The resumed window (the answer or child that let this owner continue) is
    // held on the owner like every earlier parked segment. While approving, it
    // is this member's consultation: retain it under the same delegation and
    // occurrence policy as `park_staged_run_events`. A delivery-stage window
    // belongs to the paused member's delivery, retained below from its boundary.
    let resume_start = owner.deferred_events.len();
    owner.deferred_events.append(events);
    let stage = owner.staged.as_ref().map(|staged| staged.stage);
    if stage == Some(BatchDeliveryStage::Approving) {
        retain_batch_segment(
            state,
            &mut owner.logical_zone_change_group,
            &owner.deferred_events[resume_start..],
            owner.component_delivery_parent.as_ref(),
            collector,
        )
        .expect("resumed staged approval retains its exact consultation segment");
    }

    if stage == Some(BatchDeliveryStage::Delivering) {
        if let Some(paused) = owner.paused_current.clone() {
            // A resumed pause is terminal for this delivery even when the
            // sidecar classification is absent: its own retained events are the
            // authoritative witness (the same rule the legacy drain applies).
            let terminal = paused.terminal_completion_after_resume();
            retain_batch_segment(
                state,
                &mut owner.logical_zone_change_group,
                &paused.delivery_events,
                owner.component_delivery_parent.as_ref(),
                collector,
            )
            .expect("resumed staged batch retains its exact paused delivery");
            owner
                .logical_zone_change_group
                .record_delivery_completion(paused.member.object_id, terminal)
                .expect("resumed staged member records its exact terminal outcome");
            if let Some(index) = owner.staged.as_ref().and_then(|staged| {
                staged
                    .members
                    .iter()
                    .position(|member| member.identity == paused.member)
            }) {
                mark_staged_member_terminal(state, &mut owner, index, terminal, events);
            }
        }
    }

    let stop = match stage {
        Some(BatchDeliveryStage::Approving) => {
            let _ = finalize_staged_pending_outcome_on(state, &mut owner, events);
            run_staged_batch(state, &mut owner, events, 0)
        }
        Some(BatchDeliveryStage::Arranging) => {
            if matches!(state.waiting_for, WaitingFor::DigRestSplitChoice { .. }) {
                StagedStop::Arranging
            } else {
                run_staged_batch(state, &mut owner, events, 0)
            }
        }
        _ => run_staged_batch(state, &mut owner, events, 0),
    };

    match stop {
        StagedStop::Paused | StagedStop::Arranging => {
            state.repark_batch_owner_below_children(owner, repark_boundary);
        }
        StagedStop::Delivered => {
            if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                state.waiting_for = WaitingFor::Priority {
                    player: state.active_player,
                };
            }
            let deferred_events = std::mem::take(&mut owner.deferred_events);
            settle_batch_owner(state, owner, deferred_events, events);
        }
    }
}

/// CR 730.3 + CR 603.2c + CR 616.1: hand a merged permanent's departure back to
/// the logical owner that announced it, now the top frame (a `BatchDelivery` or
/// a `ChangeZone` iteration). The handed-back slice is exactly the component
/// batch's retained delivery occurrences, so the owner collects the one
/// departure once and nothing else from the action. While the owner's group
/// still awaits the member, the slice and the member's single terminal outcome
/// settle its paused boundary, which its own drain collects. A member the owner
/// already retired because its player left the game (CR 800.4a) is not
/// reclassified: the owner collects the slice now and still resumes its tail.
fn hand_back_component_departure(
    state: &mut GameState,
    link: &PendingComponentDeliveryParent,
    component_group: &LogicalZoneChangeGroup,
) {
    let departure: Vec<GameEvent> = component_group
        .all_origin_occurrences
        .iter()
        .map(|occurrence| occurrence.event.clone())
        .collect();
    let owner_outcome = state
        .resolution_stack
        .component_owner_group_mut(link)
        .expect("component child reveals its original owner")
        .member_outcome(link.member)
        .cloned()
        .expect("the announcing owner announced the delegated member");
    match owner_outcome {
        LogicalZoneChangeTerminalOutcome::Pending => {
            let terminal = match component_group.member_outcome(link.member) {
                Some(LogicalZoneChangeTerminalOutcome::Moved { .. }) => ZoneMoveCompletion::Moved,
                Some(LogicalZoneChangeTerminalOutcome::Prevented) => ZoneMoveCompletion::Prevented,
                Some(LogicalZoneChangeTerminalOutcome::Remained) => ZoneMoveCompletion::Remained,
                Some(
                    LogicalZoneChangeTerminalOutcome::Pending
                    | LogicalZoneChangeTerminalOutcome::AbandonedByPlayerLeft
                    | LogicalZoneChangeTerminalOutcome::Preempted,
                )
                | None => {
                    panic!("settled component handback requires a terminal original delivery")
                }
            };
            assert!(state.capture_paused_zone_change_delivery(
                link.member,
                &link.expected_event,
                &departure,
                terminal
            ));
            crate::game::effects::settle_replaced_forwarded_zone_delivery(
                state,
                link.member,
                &departure,
            );
        }
        LogicalZoneChangeTerminalOutcome::AbandonedByPlayerLeft => {
            let mut owner_group = state
                .resolution_stack
                .component_owner_group_mut(link)
                .expect("component child reveals its original owner")
                .clone();
            crate::game::triggers::append_and_collect_logical_zone_trigger_segment(
                state,
                &mut owner_group,
                &departure,
            )
            .expect("the announcing owner retains the handed-back slice");
            *state
                .resolution_stack
                .component_owner_group_mut(link)
                .expect("component child reveals its original owner") = owner_group;
        }
        LogicalZoneChangeTerminalOutcome::Moved { .. }
        | LogicalZoneChangeTerminalOutcome::Prevented
        | LogicalZoneChangeTerminalOutcome::Remained
        | LogicalZoneChangeTerminalOutcome::Preempted => {
            panic!("an announcing owner records a delegated member only through its handback")
        }
    }
}

#[cfg(test)]
mod paused_search_audience_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::game_state::{
        HiddenSearchAudience, LibrarySearchDeliveryResume, PendingBatchDeliveries,
        PendingReplacement, PendingZoneChangeDelivery, ZoneMoveCompletion,
    };
    use crate::types::identifiers::CardId;

    #[test]
    fn paused_batch_settlement_preserves_exact_search_audience_identity() {
        let mut state = GameState::new_two_player(42);
        let first = create_object(
            &mut state,
            CardId(91001),
            PlayerId(0),
            "Paused search member".to_string(),
            Zone::Graveyard,
        );
        let second = create_object(
            &mut state,
            CardId(91002),
            PlayerId(0),
            "Other searched card".to_string(),
            Zone::Graveyard,
        );
        let identity_a = ObjectIncarnationRef::from_object(&state.objects[&first]);
        let identity_b = ObjectIncarnationRef::from_object(&state.objects[&second]);

        let mut paused = PendingZoneChangeDelivery::new(
            identity_a,
            ProposedEvent::zone_change(first, Zone::Graveyard, Zone::Hand, None),
        );
        paused.terminal_completion = Some(ZoneMoveCompletion::Remained);

        let completion = BatchCompletion::LibrarySearchDeliverySettled {
            resume: LibrarySearchDeliveryResume::Standard {
                searcher: PlayerId(0),
                hidden_search_audiences: vec![
                    HiddenSearchAudience {
                        identity: identity_a,
                        audience: vec![PlayerId(0)],
                    },
                    HiddenSearchAudience {
                        identity: identity_b,
                        audience: vec![PlayerId(1)],
                    },
                ],
            },
        };
        let logical_zone_change_group =
            crate::game::triggers::allocate_logical_zone_change_group(&mut state, &[]);
        state.push_batch_delivery(PendingBatchDeliveries {
            component_delivery_parent: None,
            library_reorder: None,
            logical_zone_change_group,
            paused_current: Some(paused),
            remaining: Vec::new(),
            destination: Zone::Hand,
            source_id: None,
            enter_tapped: EtbTapState::Unspecified,
            exile_tracking: ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: Some(completion),
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: Vec::new(),
            zone_change_record_start: 0,
            deferred_events: Vec::new(),
            staged: None,
            pre_entry_battlefield: None,
        });

        drain_pending_batch_deliveries(&mut state, &mut Vec::new());

        assert_eq!(
            state.completed_hidden_search_audiences,
            vec![
                HiddenSearchAudience {
                    identity: identity_a,
                    audience: vec![PlayerId(0)],
                },
                HiddenSearchAudience {
                    identity: identity_b,
                    audience: vec![PlayerId(1)],
                },
            ],
            "paused settlement must retain each searched incarnation's own audience"
        );
        assert!(
            state.completed_hidden_search_audiences.iter().all(|entry| {
                !(entry.identity == identity_a && entry.audience.contains(&PlayerId(1)))
            }),
            "the paused member must not absorb the other search entry's audience"
        );
    }

    /// CR 614.12a + CR 616.1f: a parked entry whose proposal an answer has
    /// changed still settles its paused owner when the resume is Prevented.
    /// The owner parked on the original event; the shared resume reads the key
    /// through the record's pinned boundary, records the `Prevented` terminal
    /// completion on that owner, and the owner retires on its drain. The changed
    /// proposal itself is not the owner's key.
    #[test]
    fn prevented_resume_settles_the_owner_through_the_pinned_boundary() {
        let mut state = GameState::new_two_player(9783);
        let entrant = create_object(
            &mut state,
            CardId(9783),
            PlayerId(0),
            "Parked entrant".to_string(),
            Zone::Graveyard,
        );
        let original =
            ProposedEvent::zone_change(entrant, Zone::Graveyard, Zone::Battlefield, None);

        state.pending_replacement = Some(PendingReplacement {
            damage_delivery_owner: None,
            settled_damage_guards: Vec::new(),
            proposed: original.clone(),
            token_substitute: None,
            sacrifice_provenance: None,
            destroy_provenance: None,
            candidates: Vec::new(),
            search_found_candidates: Vec::new(),
            ordering_peers: Vec::new(),
            depth: 0,
            is_optional: false,
            choice_player: None,
            exile_controller: None,
            exile_duration: None,
            exile_tracking: ZoneDeliveryExileTracking::None,
            excess_recipient: None,
            lifelink_bonus: 0,
            source_incarnation: None,
            may_cost_paid: false,
            may_cost_remaining: None,
            delivery_boundary: None,
            unrepresentable_life_change: Default::default(),
        });

        // The owner parks on the unanswered event.
        let paused_current = state
            .pending_zone_change_delivery_from_replacement()
            .expect("a parked zone change has a delivery key");
        let logical_zone_change_group = crate::game::triggers::allocate_logical_zone_change_group(
            &mut state,
            &ZoneChangeAnnouncement::all(&[entrant], Zone::Battlefield),
        );
        state.push_batch_delivery(PendingBatchDeliveries {
            component_delivery_parent: None,
            library_reorder: None,
            logical_zone_change_group,
            paused_current: Some(paused_current),
            remaining: Vec::new(),
            destination: Zone::Battlefield,
            source_id: None,
            enter_tapped: EtbTapState::Unspecified,
            exile_tracking: ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: Vec::new(),
            zone_change_record_start: 0,
            deferred_events: Vec::new(),
            staged: None,
            pre_entry_battlefield: None,
        });

        // An answer pins the boundary, then changes the proposal.
        let pending = state.pending_replacement.as_mut().expect("parked entry");
        pending.pin_delivery_boundary();
        if let ProposedEvent::ZoneChange { enter_tapped, .. } = &mut pending.proposed {
            *enter_tapped = EtbTapState::Tapped;
        }
        let changed = pending.proposed.clone();
        assert_ne!(changed, original, "reach: the proposal changed");

        // The shared resume reads the owner key before the record is consumed,
        // and the replacement resolves as Prevented.
        let key = state
            .pending_zone_change_delivery_from_replacement()
            .expect("the key survives the change");
        assert_eq!(key.expected_event, original);
        state.pending_replacement = None;
        let member = key.member;
        assert!(
            !state.capture_paused_zone_change_delivery(
                member,
                &changed,
                &[],
                ZoneMoveCompletion::Prevented
            ),
            "the changed proposal is not the owner's key"
        );
        assert!(state.capture_paused_zone_change_delivery(
            member,
            &key.expected_event,
            &[],
            ZoneMoveCompletion::Prevented
        ));
        assert_eq!(
            state
                .active_batch_delivery()
                .and_then(|owner| owner.paused_current.as_ref())
                .and_then(|paused| paused.terminal_completion),
            Some(ZoneMoveCompletion::Prevented)
        );

        drain_pending_batch_deliveries(&mut state, &mut Vec::new());
        assert!(
            state.active_batch_delivery().is_none(),
            "the settled owner retires"
        );
    }
}

/// Deliver an event that already passed the replacement consult. Only callable
/// with the `ApprovedZoneChange` proof token — the consult-once/deliver-once
/// contract for every bucket-A post-replacement site (destroy/sacrifice/SBA
/// lowering, the replacement-choice resume path, land play).
pub(crate) fn deliver(
    state: &mut GameState,
    approved: ApprovedZoneChange,
    ctx: DeliveryCtx,
    events: &mut Vec<GameEvent>,
) -> ZoneDeliveryResult {
    deliver_batch_member(state, approved, ctx, None, events)
}

pub(crate) fn deliver_batch_member(
    state: &mut GameState,
    approved: ApprovedZoneChange,
    ctx: DeliveryCtx,
    owner: Option<MemberDeliveryOwner>,
    events: &mut Vec<GameEvent>,
) -> ZoneDeliveryResult {
    let track_exiled_by_source = matches!(
        ctx.exile_links.tracking,
        ZoneDeliveryExileTracking::TrackBySource
    );
    deliver_replaced_batch_member(
        state,
        approved.event,
        ctx.source_id,
        ctx.exile_links.duration.as_ref(),
        ctx.exile_links.controller,
        track_exiled_by_source,
        ctx.drain,
        PausedEntryAttackSeat::DeliverySeat,
        None,
        owner,
        DeliveryAttachView::Unchecked,
        events,
    )
}

/// CR 616.1 + CR 303.4f + CR 608.3c: deliver a zone change resumed after a
/// replacement-ordering or as-enters choice paused it outside a staged batch
/// (`engine_replacement`'s resume). An Aura put onto the battlefield by any
/// means other than resolving as an Aura spell gets the CR 303.4f/g host
/// consult its unpaused entry gets, through the shared seam
/// ([`deliver_replaced_zone_change_with_aura_host`]), which drains the
/// post-replacement continuation in its delivery tail. Every other delivery,
/// a resolving Aura spell's included (`resolving_spell`; CR 608.3c attaches it
/// in the caller's epilogue), is [`deliver_batch_member`], unchanged; its
/// completion is read from its events.
#[inline(never)]
pub(crate) fn deliver_resumed_zone_change(
    state: &mut GameState,
    approved: ApprovedZoneChange,
    ctx: DeliveryCtx,
    owner: Option<MemberDeliveryOwner>,
    resolving_spell: bool,
    events: &mut Vec<GameEvent>,
) -> AuraAwareZoneDelivery {
    let ProposedEvent::ZoneChange { object_id, to, .. } = &approved.event else {
        unreachable!("an approved zone change is a ZoneChange");
    };
    let (object_id, to) = (*object_id, *to);
    let member = state
        .objects
        .get(&object_id)
        .map(ObjectIncarnationRef::from_object);
    // CR 303.4f: an Aura entering other than as a resolving Aura spell, judged
    // as it would exist on the battlefield (CR 614.12).
    let consults_host = to == Zone::Battlefield
        && !resolving_spell
        && aura_entry_view(state, &approved.event).is_some_and(|view| has_aura_subtype(&view));
    if let (true, Some(member)) = (consults_host, member) {
        return deliver_replaced_zone_change_with_aura_host(
            state,
            object_id,
            member,
            approved.event,
            ctx.source_id,
            ctx.exile_links.duration.as_ref(),
            ctx.exile_links.controller,
            matches!(
                ctx.exile_links.tracking,
                ZoneDeliveryExileTracking::TrackBySource
            ),
            PausedEntryAttackSeat::DeliverySeat,
            None,
            owner,
            events,
        );
    }
    let delivery_start = events.len();
    match deliver_batch_member(state, approved, ctx, owner, events) {
        ZoneDeliveryResult::Done => AuraAwareZoneDelivery::Completed(
            member.map_or(ZoneMoveCompletion::Remained, |member| {
                zone_move_completion_from_delivery(member, &events[delivery_start..])
            }),
        ),
        ZoneDeliveryResult::NeedsChoice(player) => AuraAwareZoneDelivery::NeedsChoice(player),
    }
}

/// CR 614.1c + CR 122.1: Collect the additional ETB counters that active
/// "[scope] creatures you control enter with an additional [counter] counter on
/// them" statics contribute to the object that just entered the battlefield.
///
/// Scans the static sources that were already functioning before the zone move
/// for the `StaticMode::EntersWithAdditionalCounters` variant and tests each
/// one's `affected` filter against the entering object, using a `FilterContext`
/// anchored at the STATIC's source. Anchoring at the source is what makes the
/// "Other creatures you control" qualifier exclude the static's own permanent
/// (`FilterProp::Another` compares the candidate against the context source).
///
/// Returns an aggregated `(CounterType, count)` list so multiple active sources
/// stack additively (CR 616.1f: repeat the replacement process until none apply).
/// The caller folds this through the shared `apply_etb_counters` resolver.
///
/// When the entry carries a simultaneous "is/has" effect (`with_entry_effect`), the
/// entrant is read with it applied through one projection, built at most once and only
/// when a functioning static is read.
fn enters_with_additional_counters_for_entry(
    state: &GameState,
    object_id: ObjectId,
    static_defs: &[(ObjectId, StaticDefinition)],
    with_entry_effect: Option<&WithEntryEffect>,
) -> Vec<(CounterType, u32)> {
    let mut additional: Vec<(CounterType, u32)> = Vec::new();
    let carried_projection = std::cell::OnceCell::new();
    for (source_id, def) in static_defs {
        let Some(source_obj) = state.objects.get(source_id) else {
            continue;
        };
        let crate::types::statics::StaticMode::EntersWithAdditionalCounters {
            counter_type,
            count,
        } = &def.mode
        else {
            continue;
        };
        let Some(affected) = def.affected.as_ref() else {
            continue;
        };
        // CR 109.5: evaluate the "you control" + Other/Legendary/Nontoken filter
        // with the static's source as the context anchor.
        let ctx = crate::game::filter::FilterContext::from_source(state, source_obj.id);
        // CR 614.12 + CR 611.2e + CR 614.1c: an entry whose resolution applies a
        // simultaneous "is/has" effect is matched with that effect applied.
        let carried = carried_projection
            .get_or_init(|| {
                with_entry_effect.and_then(|effect| {
                    crate::game::filter::BattlefieldEntrantProjection::entered(
                        state, object_id, effect,
                    )
                })
            })
            .as_ref();
        let matches = if let Some(projection) = carried {
            projection.matches(affected, &ctx)
        } else {
            // CR 614.12: an entrant whose as-enters choices were made before it
            // entered is matched as it exists with its own statics applied — the
            // layer pass hasn't run on it yet — when that's proven for this filter.
            let projected =
                crate::game::filter::EntryProjection::delivered(state, object_id, affected);
            match projected.as_ref() {
                Some(entrant) => crate::game::filter::matches_target_filter_on_object(
                    state, entrant, affected, &ctx,
                ),
                None => {
                    crate::game::filter::matches_target_filter(state, object_id, affected, &ctx)
                }
            }
        };
        if matches {
            additional.push((counter_type.clone(), *count));
        }
    }
    additional
}

#[allow(clippy::too_many_arguments)]
fn append_zone_delivery_tail_after_counter_pause(
    state: &mut GameState,
    object_id: ObjectId,
    from: Zone,
    to: Zone,
    cause: Option<ObjectId>,
    source_id: Option<ObjectId>,
    duration: Option<&Duration>,
    exile_controller: Option<PlayerId>,
    exile_tracking: ZoneDeliveryExileTracking,
    drain: PostReplacementDrainOwner,
    enters_attacking: bool,
    clear_pending_etb_counters: Option<ObjectId>,
) -> ZoneDeliveryResult {
    let mut actions = Vec::new();
    if let Some(object_id) = clear_pending_etb_counters {
        actions.push(PendingCounterPostAction::ClearPendingEtbCounters { object_id });
    }
    actions.push(PendingCounterPostAction::ContinueZoneDeliveryTail {
        object_id,
        from,
        to,
        cause,
        source_id,
        duration: duration.cloned(),
        exile_controller,
        exile_tracking,
        drain,
        enters_attacking,
    });
    crate::game::effects::counters::append_pending_counter_post_actions(state, actions);
    replacement_pause_delivery_result(state)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_zone_delivery_tail(
    state: &mut GameState,
    object_id: ObjectId,
    from: Zone,
    to: Zone,
    cause: Option<ObjectId>,
    source_id: Option<ObjectId>,
    duration: Option<&Duration>,
    exile_controller: Option<PlayerId>,
    exile_tracking: ZoneDeliveryExileTracking,
    drain: PostReplacementDrainOwner,
    // CR 701.24a: when a specific library position was requested, the object was
    // placed at that index and the library is NOT shuffled — a placement
    // instruction is not a shuffle instruction (CR 701.24a defines shuffling).
    // `None` = plain library-destination ZoneChange, which the tail's auto-shuffle
    // convention then randomizes. The counter-pause continuation
    // (`ContinueZoneDeliveryTail`) never carries a placement: library placements
    // bear no enters-with counters and never enter the battlefield, so they
    // never reach the counter-replacement pause that re-enters this tail.
    library_placement: Option<&LibraryPosition>,
    events: &mut Vec<GameEvent>,
) -> ZoneDeliveryResult {
    // CR 701.24a: To shuffle a library, randomize the cards within it so that
    // no player knows their order. A request that places the object at a specific
    // position is NOT a shuffle (a placement instruction is not a shuffle
    // instruction), so suppress the tail's auto-shuffle convention when a
    // `library_placement` was honored by the move above. (CR 701.24g — shuffle and
    // placement instructed simultaneously, shuffle-with-object-pinned — is a
    // different case that does not arise here.)
    if to == Zone::Library && library_placement.is_none() {
        let owner = state.objects.get(&object_id).map(|o| o.owner);
        if let Some(owner) = owner {
            shuffle_library(state, owner, events);
        }
    }
    // Track cards exiled by the source. Some linked exiles return when the
    // source leaves; others are just remembered as "exiled with" the source.
    // Route through `exile_links::push_with_kind` so the link is deduped on the
    // `(exiled_id, source_id)` pair AND the per-turn `cards_exiled_with_source_
    // this_turn` rolling list stays in lockstep — matching the behavior of callers
    // that previously pushed via `push_tracked_by_source` (e.g. `ExileTop`).
    if to == Zone::Exile {
        if let Some(source_id) = cause.or(source_id) {
            let kind = match duration {
                Some(d) if d.ends_when_host_leaves_play() => {
                    Some(ExileLinkKind::UntilSourceLeaves { return_zone: from })
                }
                Some(Duration::UntilOpponentBecomesMonarch) => {
                    exile_controller.map(|controller| ExileLinkKind::UntilOpponentBecomesMonarch {
                        return_zone: from,
                        controller,
                    })
                }
                // CR 607.2b: track either when the caller already determined
                // (via `should_track_exiled_by_source`, ability-chain-aware)
                // that this exile must be linked, OR when the resolved source
                // independently carries a "cards exiled with [this object]"
                // ability — the auto-detect a bare replacement redirect (SBA
                // death, `Effect::Destroy`, `Effect::Sacrifice`, none of which
                // resolve through an ability chain) needs, since those callers
                // have no `ResolvedAbility` to run the ability-level half of
                // that check against. CR 607.2q: a tracked exile made while its
                // source is a spell being cast pays that cast's cost, so its kind
                // is `CastCost` (`exile_links::tracked_link_kind`).
                _ if matches!(exile_tracking, ZoneDeliveryExileTracking::TrackBySource)
                    || crate::game::exile_links::source_is_linked_exile_consumer(
                        state, source_id,
                    ) =>
                {
                    Some(crate::game::exile_links::tracked_link_kind(
                        state, source_id,
                    ))
                }
                _ => None,
            };
            if let Some(kind) = kind {
                crate::game::exile_links::push_with_kind(state, object_id, source_id, kind);
            }
        }
    }
    // CR 614.12a: Drain mandatory replacement post-effects after the zone
    // change completes. This shared delivery path covers effect-driven moves
    // (`ChangeZone`) in the same way stack resolution and land play already
    // do, so as-enters work such as "enters prepared" or persisted choices
    // applies before triggers and priority.
    //
    // CR 614.12a: A Devour as-enters sacrifice surfaces its own interactive
    // `EffectZoneChoice` here. Surface that pause to the caller via
    // `NeedsChoice` so the mass/single zone-change loop stashes the remaining
    // co-entering members and resumes after the choice (instead of dropping
    // them, issue #535 class).
    //
    // `CallerEpilogue` (the replacement-choice resume path) skips this drain:
    // its epilogue drains the continuation itself, WITH the spell-resolution
    // ctx and with `post_replacement_source` cleared for zone changes, and
    // only after `apply_pending_spell_resolution` (Phase-B divergence
    // reconciliation — the tail is parameterized instead of copied).
    if matches!(drain, PostReplacementDrainOwner::DeliveryTail)
        && state.has_post_replacement_drain()
    {
        // CR 603.6d + CR 614.12a: For an "as-enters" (battlefield-entry) Moved
        // post-effect, the effect resolves against the zone-changing object (the
        // ENTRANT), NOT the replacement's host source. Drop the stashed host
        // source slot for battlefield entries — exactly as the cast-resolution
        // (`stack.rs`), land-play (`engine.rs`), and replacement-choice resume
        // (`engine_replacement.rs`) drain sites already do — so a non-self `Moved`
        // GenericEffect (Displaced Dinosaurs: "As a historic permanent you control
        // enters, it becomes a 7/7 Dinosaur creature in addition to its other
        // types") binds its `SelfRef` execute to the entrant, not the host.
        //
        // Scoped to `to == Battlefield`: only as-enters replacements bind to the
        // entrant. A non-battlefield delivery that incidentally drains an outer
        // effect's still-pending continuation here (e.g. a Mill replacement's
        // doubling continuation while its milled cards move to the graveyard)
        // must keep the host source slot — its post-effect belongs to the host,
        // not the moved card.
        if to == Zone::Battlefield {
            state.clear_post_replacement_source();
        }
        let waiting_for = crate::game::engine_replacement::apply_pending_post_replacement_effect(
            state,
            Some(object_id),
            None,
            Some(crate::types::replacements::ReplacementEvent::Moved),
            events,
        );
        if let Some(wf) = waiting_for {
            if !matches!(wf, WaitingFor::Priority { .. }) {
                if matches!(wf, WaitingFor::CopyTargetChoice { .. }) {
                    if let Some(LiminalEntryKind::Meld {
                        context,
                        attack_target,
                        ..
                    }) = state
                        .liminal_entries
                        .get(&object_id)
                        .map(|entry| entry.kind.clone())
                    {
                        state.pending_liminal_entry_resume =
                            Some(PendingLiminalEntryResume::Meld {
                                source_id: object_id,
                                player: wf.acting_player().unwrap_or(state.active_player),
                                context,
                                attack_target,
                            });
                    }
                }
                state.waiting_for = wf;
                return replacement_pause_delivery_result(state);
            }
        }
    }
    ZoneDeliveryResult::Done
}

/// CR 614.12 + CR 303.4f: the characteristics the CR 303.4f/g consult must read
/// for `object_id` — "the characteristics of the permanent as it would exist on
/// the battlefield".
///
/// A liminal entry IS that projection, and while it is pending the object still
/// stored under the same id is the entrant's PRE-entry self: for a meld
/// (`LiminalEntryKind::Meld`) that is the exiled front-face component card, which
/// is not an Aura and carries none of the result face's `Enchant` abilities.
/// Reading `state.objects` alone therefore made the consult blind to every
/// card-backed liminal Aura entrant. Same dual lookup, in the same precedence,
/// that the intrinsic enter-with-counters seeding in
/// `consult_and_deliver_zone_change` and `copy_effect_for_source` already use.
fn entering_object_projection(state: &GameState, object_id: ObjectId) -> Option<&GameObject> {
    state.entering_or_live_object(object_id)
}

/// CR 614.12: the entrant of a battlefield entry the Aura-host consult judges,
/// as it would exist on the battlefield: "the characteristics of the permanent
/// as it would exist on the battlefield, taking into account ... continuous
/// effects that already exist and would apply to the permanent". The cheap view
/// is read first: the back face of a transformed entry
/// ([`replacement::transformed_entry_view`]), else the liminal or stored entrant
/// ([`entering_object_projection`]). A card whose entering face lacks the Aura
/// subtype is not projected, which bounds the state clone and the layer pass to
/// Aura entries. An Aura is placed on a scratch battlefield as the new object
/// under the controller it enters under, with the event's face-down, choice and
/// copy characteristics, on the board before the event
/// ([`crate::game::filter::BattlefieldEntrantProjection::for_battlefield_entry`]).
/// When that placement is refused (a liminal or melded entrant), the cheap view
/// is kept.
fn aura_entry_view<'a>(state: &'a GameState, event: &ProposedEvent) -> Option<Cow<'a, GameObject>> {
    let ProposedEvent::ZoneChange { object_id, .. } = event else {
        return None;
    };
    let cheap = match replacement::transformed_entry_view(state, event) {
        Some(view) => Cow::Owned(view),
        None => Cow::Borrowed(entering_object_projection(state, *object_id)?),
    };
    if !has_aura_subtype(&cheap) {
        return Some(cheap);
    }
    Some(
        crate::game::filter::BattlefieldEntrantProjection::for_battlefield_entry(state, event)
            .and_then(|projection| projection.entrant().cloned())
            .map_or(cheap, Cow::Owned),
    )
}

/// CR 614.12 + CR 303.4f + CR 303.4i: the entrant the entry's attachment is
/// judged on, read before the move. The stored object still carries its old
/// zone's layered characteristics until the next layer pass. Used by delivery
/// for entries with no host check ([`DeliveryAttachView::Unchecked`]).
///
/// `None` unless the event is a battlefield entry carrying a host and the
/// entrant is an Aura with an Enchant ability (the entrants the consult
/// judges). Boxed because the caller sits in recursive resolution.
fn entry_attach_view(state: &GameState, event: &ProposedEvent) -> Option<Box<GameObject>> {
    let ProposedEvent::ZoneChange {
        to: Zone::Battlefield,
        attach_to: Some(_),
        ..
    } = event
    else {
        return None;
    };
    aura_entry_view(state, event)
        .filter(|view| aura_enchant_filter_of(view).is_some())
        .map(|view| Box::new(view.into_owned()))
}

/// CR 614.12: where delivery gets the Aura view its attach is judged on.
/// One battlefield projection serves both the host check and the attach.
enum DeliveryAttachView {
    /// No host check ran for this entry: delivery reads the view itself
    /// ([`entry_attach_view`]).
    Unchecked,
    /// The host check ran and hands over the view it judged the host on, and
    /// the board it judged it on; `None` when delivery has no attach to judge
    /// (no Aura-host question, or the host is left to a choice). Never
    /// re-projected.
    HostChecked(Option<Box<JudgedAura>>),
}

fn has_aura_subtype(obj: &GameObject) -> bool {
    obj.card_types.subtypes.iter().any(|s| s == "Aura")
}

/// CR 303.4d: "An Aura that's also a creature can't enchant anything." Such an
/// entrant has no legal host, so its entry does not happen (CR 303.4g /
/// CR 303.4i).
fn is_creature_aura(entrant: &GameObject) -> bool {
    has_aura_subtype(entrant)
        && entrant
            .card_types
            .core_types
            .contains(&crate::types::card_type::CoreType::Creature)
}

/// CR 303.4 + CR 702.5: the Enchant ability an ENTRANT will have on the
/// battlefield, read from an explicitly supplied projection.
///
/// Reads a supplied object so a seam holding a projection that is not
/// (yet) the object stored under its id can consult it — CR 614.12's "the
/// characteristics of the permanent as it would exist on the battlefield". Two
/// seams need that: a liminal entrant, whose id still holds the pre-entry
/// component card, and a non-liminal copy token whose CR 707.9 exceptions are
/// applied by a later, unjournaled seam.
pub(crate) fn aura_enchant_filter_of(obj: &GameObject) -> Option<TargetFilter> {
    if !has_aura_subtype(obj) {
        return None;
    }
    // CR 303.4d: An Aura that's also a creature can't enchant anything.
    if obj
        .card_types
        .core_types
        .contains(&crate::types::card_type::CoreType::Creature)
    {
        return None;
    }
    let filters: Vec<TargetFilter> = obj
        .keywords
        .iter()
        .filter_map(|keyword| match keyword {
            Keyword::Enchant(filter) => Some(filter.clone()),
            _ => None,
        })
        .collect();
    match filters.as_slice() {
        [] => None,
        [filter] => Some(filter.clone()),
        _ => Some(TargetFilter::And { filters }),
    }
}

/// CR 303.4f + CR 614.12: what an entering Aura's host is judged on. The
/// host is chosen "as the Aura enters", so it is judged on the board before
/// the entry: a permanent entering at the same time (a member of the same
/// logical zone-change group, or a token of the same batch) did not exist then,
/// none of its continuous effects applies to the hosts, and it is never a host,
/// in any zone the enchant ability reaches (Replenish ruling: "Auras can only be
/// placed on permanents that were on the battlefield before this effect started
/// to resolve."). Known gap: a token Aura's own characteristics (colors, types,
/// enchant ability) are still read from its live object, where an earlier token
/// of the same batch can apply a static.
struct AuraHostBoard<'a> {
    /// The board the enumeration and the attach gates read.
    board: Cow<'a, GameState>,
    /// The co-entrants, which are never hosts.
    never_hosts: Vec<ObjectId>,
}

impl<'a> AuraHostBoard<'a> {
    /// CR 614.4 + CR 614.12 + CR 400.7: the board before a card entry event,
    /// [`crate::game::filter::BattlefieldEntrantProjection::pre_event_board`]
    /// (an earlier member moved back to its origin on a copy), and every member
    /// as a never-host, except one the event leaves where it was: still on the
    /// battlefield as the incarnation the event announced, or, CR 614.17d, a
    /// card a "can't enter the battlefield" effect keeps where it is (a card
    /// Grafdigger's Cage keeps in the graveyard never enters, so it is not
    /// entering at the same time). That prohibition is judged on the pre-entry
    /// board (CR 303.4f + CR 614.12), so a member delivered earlier that
    /// switches the Cage off (Song of the Dryads) does not make the card a
    /// co-entrant for the host judgment.
    fn for_entry(
        state: &'a GameState,
        entrant: ObjectId,
        co_entrants: Option<&CoEntrants>,
    ) -> Self {
        let board =
            crate::game::filter::BattlefieldEntrantProjection::pre_event_board(state, co_entrants)
                .unwrap_or(Cow::Borrowed(state));
        let never_hosts = co_entrants
            .map(|co_entrants| {
                co_entrants
                    .as_slice()
                    .iter()
                    .filter(|member| !Self::left_in_place(state, &board, member))
                    .map(|member| member.object_id)
                    .collect()
            })
            .unwrap_or_default();
        Self::without_entrant(board, entrant, never_hosts)
    }

    /// CR 614.12 + CR 111.1: the board before a token batch entry,
    /// [`crate::game::filter::pre_entry_board`] without `absent` (the tokens of
    /// the same batch), which are never hosts.
    fn for_token_batch(state: &'a GameState, entrant: ObjectId, absent: &[ObjectId]) -> Self {
        Self::without_entrant(
            crate::game::filter::pre_entry_board(state, absent),
            entrant,
            absent.to_vec(),
        )
    }

    /// Whether the entry event leaves `member` where it was (see [`Self::for_entry`]).
    /// Whether a member already sits on the battlefield is read on the live
    /// `state`, where the event has delivered it; whether a "can't enter the
    /// battlefield" effect keeps it in place is read on the pre-entry `board`.
    fn left_in_place(state: &GameState, board: &GameState, member: &ObjectIncarnationRef) -> bool {
        state.objects.get(&member.object_id).is_some_and(|obj| {
            if obj.zone == Zone::Battlefield {
                ObjectIncarnationRef::from_object(obj) == *member
            } else {
                // CR 614.17d + CR 614.12: a card that can't enter the battlefield
                // stays where it is, judged on the board before the entry, so a
                // member delivered earlier (an Aura that switches the prohibition
                // source off) does not change the verdict.
                board
                    .objects
                    .get(&member.object_id)
                    .is_some_and(|obj| zones::is_blocked_from_entering_battlefield(board, obj))
            }
        })
    }

    /// An owned board also leaves the entrant out, so a board rebuilt at the
    /// host-choice resume, where the Aura is already on the battlefield, is the
    /// board the consult judged on. A borrowed board stays the live state.
    fn without_entrant(
        board: Cow<'a, GameState>,
        entrant: ObjectId,
        never_hosts: Vec<ObjectId>,
    ) -> Self {
        let board = match board {
            Cow::Owned(board) => {
                let without = match crate::game::filter::pre_entry_board(&board, &[entrant]) {
                    Cow::Owned(without) => Some(without),
                    Cow::Borrowed(_) => None,
                };
                Cow::Owned(without.unwrap_or(board))
            }
            borrowed @ Cow::Borrowed(_) => borrowed,
        };
        Self { board, never_hosts }
    }

    /// The board an attach must be judged on, when it is not the live state:
    /// `None` for a borrowed board (the live state is the pre-entry board).
    fn into_judged_on(self) -> Option<Box<GameState>> {
        match self.board {
            Cow::Owned(board) => Some(Box::new(board)),
            Cow::Borrowed(_) => None,
        }
    }
}

/// CR 614.12 + CR 303.4f: an entering Aura's attach view and the board its host
/// was judged on, handed from the host consult to the attach.
pub(crate) struct JudgedAura {
    /// The Aura as it would exist on the battlefield.
    entrant: GameObject,
    /// The board the host was judged on, when it is not the live state (a
    /// co-entrant had already entered): the attach is gated on it.
    judged_on: Option<Box<GameState>>,
}

/// CR 303.4f: the legal hosts for an entering Aura, judged on `host_board`
/// ([`AuraHostBoard`]): enumerated and tested on its board, and never one of
/// its co-entrants.
///
/// `entrant` is the CR 614.12 projection of the ATTACHMENT — the characteristics
/// the Aura will have on the battlefield. Every host-legality check below that
/// reads the attachment side reads it, never `state.objects[aura_id]`: for a
/// liminal entrant that id still holds the pre-entry component card (a meld's
/// exiled front face), whose typeline, colors and controller are not the entering
/// permanent's, and for a non-liminal copy token the CR 707.9 exceptions have not
/// been stamped onto the stored object yet.
fn legal_aura_attachment_targets(
    host_board: &AuraHostBoard<'_>,
    aura_id: ObjectId,
    entrant: Option<&GameObject>,
    controller: PlayerId,
    enchant_filter: &TargetFilter,
) -> Vec<TargetRef> {
    let state: &GameState = &host_board.board;
    let ctx = crate::game::filter::FilterContext::from_source_with_controller(aura_id, controller);
    // CR 303.4f: the controller chooses a legal object per the Aura's current
    // enchant ability. Enumerate candidate hosts across whatever zone(s) that
    // ability implies — an ordinary Aura (Pacifism) imposes no zone property and
    // defaults to the battlefield, while a graveyard/hand-scoped enchant ability
    // (Animate Dead, Dance of the Dead, Spellweaver Volute, Don't Worry About It)
    // carries a `FilterProp::InZone`/`InAnyZone` that `extract_zones` surfaces.
    // Mirrors `object_count_matching_ids` in `game/quantity.rs`. Using
    // `zone_object_ids` for the battlefield case also (correctly) excludes
    // phased-out permanents per CR 702.26b — they're treated as nonexistent and
    // can never be a legal new host.
    let zones = enchant_filter.extract_zones();
    let zones = if zones.is_empty() {
        vec![Zone::Battlefield]
    } else {
        zones
    };
    let mut targets: Vec<TargetRef> = zones
        .into_iter()
        .flat_map(|zone| crate::game::targeting::zone_object_ids(state, zone))
        // CR 303.4d: an Aura can't enchant itself.
        .filter(|id| *id != aura_id)
        // CR 303.4f + CR 614.12: a permanent entering at the same time is never a host.
        .filter(|id| !host_board.never_hosts.contains(id))
        // CR 115.1b + CR 303.4f: this consult is a controller CHOICE, not a
        // targeting event (an Aura permanent doesn't target) — use
        // `matches_target_filter`, never the `find_legal_targets` enumerator, so
        // hexproof (CR 702.11) / shroud (CR 702.18) never remove a legal host.
        .filter(|id| crate::game::filter::matches_target_filter(state, *id, enchant_filter, &ctx))
        // CR 701.3a + CR 702.16c: host-side prohibitions and protection, read
        // against the CR 614.12 entrant projection so a protection or
        // attachment-restriction match is computed from the characteristics the
        // permanent will have on the battlefield.
        .filter(|id| {
            crate::game::effects::attach::can_attach_to_object_projected(
                state, aura_id, entrant, *id,
            )
        })
        .map(TargetRef::Object)
        .collect();

    targets.extend(state.players.iter().filter_map(|player| {
        // Hygiene routing, behaviour-neutral by construction: `is_eliminated ||
        // is_phased_out()` on an iterated member is the negation of what
        // `players::player_exists_for_choice` spells for a member already known to be in
        // `state.players`. Routed so an existence fix propagates here for free.
        if !crate::game::players::player_exists_for_choice(state, player.id) {
            return None;
        }
        // CR 303.4c + CR 702.16c: the player-host mirror of the object-host
        // legality filter above. Without it an illegal player counts as a legal
        // host, which suppresses the CR 303.4g denial: the Curse token copy is
        // created, `attach_to_player` no-ops on the illegality, and CR 704.5m
        // sweeps it — exactly the entered-then-died bug this seam exists to
        // prevent, on the player axis.
        if !crate::game::effects::attach::can_attach_to_player_projected(state, entrant, player.id)
        {
            return None;
        }
        if crate::game::filter::player_matches_target_filter_in_state(
            state,
            enchant_filter,
            player.id,
            Some(controller),
            Some(aura_id),
        ) {
            Some(TargetRef::Player(player.id))
        } else {
            None
        }
    }));

    targets
}

/// CR 303.4g: the fate of an Aura that is entering the battlefield when "there
/// is no legal object or player for it to enchant".
///
/// Three outcomes, because the rule states three — and NONE of them is "enter
/// unattached and let the CR 704.5m state-based action sweep it". The rule
/// denies the entry itself, so a seam that can still decide must decide here;
/// anything the game could observe of that entry is an event the rules say never
/// happened.
pub(crate) enum UnhostedAuraEntry {
    /// CR 303.4g: "If the Aura is a token, it isn't created."
    NotCreated,
    /// CR 303.4g: "the Aura remains in its current zone" — the entry does not
    /// happen and the card stays exactly where it was.
    RemainInCurrentZone,
    /// CR 303.4g: "…unless that zone is the stack. In that case, the Aura is put
    /// into its owner's graveyard instead of entering the battlefield."
    OwnersGraveyard,
}

/// CR 303.4g: select the disposition from the two facts the rule keys on — the
/// entrant's CR 111.1 token-ness, and the zone it is entering from.
///
/// Every entrant this authority answers for HAS a from-zone, because both of the
/// rule's non-token dispositions are phrased against one ("remains in its
/// current zone", "unless that zone is the stack"). That is the whole population
/// of the `ProposedEvent::ZoneChange` entry path. The other entry path,
/// `ProposedEvent::TokenEntry`, carries a `LiminalEntrant::Token` — a CR 111.1
/// token, in no zone at all — for which the rule's token clause is the only
/// applicable disposition, so that seam never asks this question.
pub(crate) fn unhosted_aura_entry(entrant: &GameObject, from: Zone) -> UnhostedAuraEntry {
    // CR 111.1: token-ness is the ONLY discriminator the rule's token clause
    // names, and it outranks the origin — a token is not created regardless of
    // which zone the effect was putting it onto the battlefield from.
    if entrant.is_token {
        return UnhostedAuraEntry::NotCreated;
    }
    match from {
        Zone::Stack => UnhostedAuraEntry::OwnersGraveyard,
        _ => UnhostedAuraEntry::RemainInCurrentZone,
    }
}

/// CR 303.4f + CR 303.4g + CR 614.12: the Aura-host half of the
/// post-replacement battlefield-entry consult. Shared by the legacy mover
/// (`execute_zone_move_with_applied_terminal`) and the staged batch delivery
/// seam, so both apply the same host legality, the same unhosted disposition
/// and the same controller-authorized prompt.
pub(crate) enum AuraHostPostReplaceOutcome {
    /// Attach to the host recorded on the event (the sole legal host, or the
    /// one the effect specified), or no Aura work. `judged` is the CR 614.12
    /// view of the Aura the host was judged on and the board it was judged on,
    /// handed to delivery so it is not projected again and the attach is gated
    /// on that board; `None` when the entry has no Aura-host question to
    /// answer (no Aura entrant with an enchant filter entering with a host).
    Deliver { judged: Option<Box<JudgedAura>> },
    /// CR 303.4g: the entry does not happen and the Aura is put into its
    /// owner's graveyard instead — a FRESH, never-consulted move.
    UnhostedOwnersGraveyard,
    /// CR 303.4g: the Aura remains in its current zone; the entry does not happen.
    Remained,
    /// CR 303.4f: several legal hosts, so the Aura's controller chooses one
    /// after the entry has been delivered. `judged` is the Aura view the hosts
    /// were judged on, `Some` only when they were judged on a board other than
    /// the live state (a co-entrant had already entered): it is parked across
    /// the prompt (`EnteringAuraAuthority`), so the resume gates the chosen
    /// host on the same board.
    NeedsHost {
        controller: PlayerId,
        aura_id: ObjectId,
        legal_targets: Vec<TargetRef>,
        judged: Option<Box<GameObject>>,
    },
}

/// CR 303.4g + CR 303.4i: the outcome of an Aura entry that does not happen:
/// no legal host exists (CR 303.4g; an Aura that is also a creature has
/// none, CR 303.4d), or the Aura can't legally enchant the bound host the
/// effect specifies (CR 303.4i); both rules state the same dispositions
/// ([`unhosted_aura_entry`]). An undefined specified host is not detected
/// here (#11713). `entrant` is the Aura as it would enter (CR 614.12).
fn unhosted_aura_outcome(entrant: Option<&GameObject>, from: Zone) -> AuraHostPostReplaceOutcome {
    match entrant.map(|entrant| unhosted_aura_entry(entrant, from)) {
        Some(UnhostedAuraEntry::OwnersGraveyard) => {
            AuraHostPostReplaceOutcome::UnhostedOwnersGraveyard
        }
        Some(UnhostedAuraEntry::NotCreated)
        | Some(UnhostedAuraEntry::RemainInCurrentZone)
        | None => AuraHostPostReplaceOutcome::Remained,
    }
}

/// CR 303.4i: the Aura-host half of a battlefield entry whose effect specifies
/// a host that is bound at the entry. The entry is delivered attached only when
/// `host` is one of the hosts this Aura could legally be attached to as it
/// enters (the CR 303.4f enumeration: enchant filter, CR 303.4d, CR 701.3a +
/// CR 702.16c, phasing, player existence); otherwise it does not happen at all,
/// with the CR 303.4g dispositions, before delivery, so CR 704.5m never sees
/// an entered Aura. CR 303.4i's undefined host is not covered here: a named
/// host that is gone reaches the consult as no host, and one that became a new
/// object (CR 400.7) is not detected (#11713). The targeted "attached to that
/// creature" / "attached to enchanted creature" returns detect it before the
/// entry (`effects::change_zone::resolve`) and keep such an Aura out of it.
///
/// CR 614.12 + CR 712.14a: legality is judged on the Aura as it would exist
/// on the battlefield ([`aura_entry_view`]), back face up for a transformed
/// entry. An Aura that is also a creature there can't enchant anything
/// (CR 303.4d). An entrant with no Aura subtype or no enchant filter as it
/// enters has no Aura-host question.
fn specified_aura_host_outcome(
    state: &GameState,
    event: &ProposedEvent,
    host: AttachTarget,
) -> AuraHostPostReplaceOutcome {
    let ProposedEvent::ZoneChange {
        object_id,
        from,
        controller_override,
        co_entrants,
        ..
    } = event
    else {
        return AuraHostPostReplaceOutcome::Deliver { judged: None };
    };
    let Some(view) = aura_entry_view(state, event) else {
        return AuraHostPostReplaceOutcome::Deliver { judged: None };
    };
    let entrant: &GameObject = &view;
    // CR 303.4d + CR 303.4i: an Aura that is also a creature as it would enter
    // can't enchant anything, so it can't legally enchant the specified host.
    if is_creature_aura(entrant) {
        return unhosted_aura_outcome(Some(entrant), *from);
    }
    let Some(enchant_filter) = aura_enchant_filter_of(entrant) else {
        return AuraHostPostReplaceOutcome::Deliver { judged: None };
    };
    // CR 110.2a: the Aura enters under the player the effect instructs, else
    // as the hostless path reads it; the enchant filter is relative to that
    // entering controller, never the owner.
    let controller = (*controller_override).unwrap_or(entrant.controller);
    let host = match host {
        AttachTarget::Object(id) => TargetRef::Object(id),
        AttachTarget::Player(id) => TargetRef::Player(id),
    };
    // CR 303.4i + CR 614.12: the specified host is checked on the board before
    // the entry, where a co-entrant isn't on the battlefield yet. No printed card
    // moves an Aura card onto a host that enters with it.
    let host_board = AuraHostBoard::for_entry(state, *object_id, co_entrants.as_deref());
    if legal_aura_attachment_targets(
        &host_board,
        *object_id,
        Some(entrant),
        controller,
        &enchant_filter,
    )
    .contains(&host)
    {
        // CR 614.12: delivery attaches on the view and the board the host was judged on.
        AuraHostPostReplaceOutcome::Deliver {
            judged: Some(Box::new(JudgedAura {
                entrant: view.into_owned(),
                judged_on: host_board.into_judged_on(),
            })),
        }
    } else {
        unhosted_aura_outcome(Some(entrant), *from)
    }
}

/// CR 303.4f + CR 303.4g + CR 303.4i: decide the Aura-host half of one
/// approved battlefield entry. Mutates `event`'s `attach_to` for a sole legal
/// host and never touches the game state. The CR 303.4i half covers a bound
/// specified host the Aura can't legally enchant, not an undefined one (#11713).
pub(crate) fn consult_aura_host_post_replace(
    state: &GameState,
    event: &mut ProposedEvent,
    _source_id: Option<ObjectId>,
) -> AuraHostPostReplaceOutcome {
    if let ProposedEvent::ZoneChange {
        to: Zone::Battlefield,
        attach_to: Some(host),
        ..
    } = &*event
    {
        return specified_aura_host_outcome(state, event, *host);
    }
    // CR 614.12: the entrant as it would exist on the battlefield, read before
    // `attach_to` is borrowed for the sole-host write below.
    let Some(view) = aura_entry_view(state, event) else {
        return AuraHostPostReplaceOutcome::Deliver { judged: None };
    };
    let ProposedEvent::ZoneChange {
        object_id,
        from,
        to: Zone::Battlefield,
        attach_to,
        controller_override,
        co_entrants,
        host_restriction,
        ..
    } = event
    else {
        return AuraHostPostReplaceOutcome::Deliver { judged: None };
    };
    // CR 303.4d + CR 303.4g: an Aura that is also a creature as it would enter
    // can't enchant anything, so there is no legal host.
    if is_creature_aura(&view) {
        return unhosted_aura_outcome(Some(&view), *from);
    }
    let Some(enchant_filter) = aura_enchant_filter_of(&view) else {
        // CR 303.4g: a restricted entry admits only hosts its enchant ability
        // also allows; an Aura with no recorded enchant ability has none, so
        // the intersection is empty and the Aura does not enter.
        if host_restriction.is_some() && has_aura_subtype(&view) {
            return unhosted_aura_outcome(Some(&view), *from);
        }
        return AuraHostPostReplaceOutcome::Deliver { judged: None };
    };
    // CR 614.12 + CR 110.2a: read the entrant's projected characteristics, not
    // the pre-entry object still stored under this id (for a meld the latter is
    // the exiled component card and has the wrong controller as well as the
    // wrong typeline).
    let controller = (*controller_override).unwrap_or(view.controller);
    // CR 303.4f + CR 614.12: the host is chosen as the Aura enters, on the board
    // before the entry; a permanent entering at the same time is never a host.
    let host_board = AuraHostBoard::for_entry(state, *object_id, co_entrants.as_deref());
    let mut legal_targets = legal_aura_attachment_targets(
        &host_board,
        *object_id,
        Some(&view),
        controller,
        &enchant_filter,
    );
    // CR 303.4f + CR 109.2: the instruction's host restriction ("Only creatures
    // can be enchanted this way") narrows the choice to permanents matching it,
    // judged on the same pre-entry board for the instruction's source and
    // controller; players and cards in other zones are never such hosts.
    if let Some(restriction) = host_restriction.as_deref() {
        let board: &GameState = &host_board.board;
        let ctx = crate::game::filter::FilterContext::from_source_with_controller(
            restriction.source_id,
            restriction.controller,
        );
        legal_targets.retain(|target| match target {
            TargetRef::Object(id) => {
                board
                    .objects
                    .get(id)
                    .is_some_and(|host| host.zone == Zone::Battlefield)
                    && crate::game::filter::matches_target_filter(
                        board,
                        *id,
                        &restriction.filter,
                        &ctx,
                    )
            }
            TargetRef::Player(_) => false,
        });
    }
    match legal_targets.as_slice() {
        // CR 303.4g: no legal object or player to enchant, so this entry does
        // not happen. Decided BEFORE delivery, i.e. before the object is
        // inserted into the battlefield and before any entry event.
        [] => unhosted_aura_outcome(Some(&view), *from),
        // CR 303.4f: the sole legal host, object or player, is recorded on the
        // event; CR 614.12: delivery attaches on the view and the board it was
        // judged on.
        [sole] => {
            *attach_to = Some(crate::game::effects::token::target_ref_to_attach_target(
                sole.clone(),
            ));
            AuraHostPostReplaceOutcome::Deliver {
                judged: Some(Box::new(JudgedAura {
                    entrant: view.into_owned(),
                    judged_on: host_board.into_judged_on(),
                })),
            }
        }
        _ => {
            // CR 303.4f: the resume gates the chosen host on the board judged
            // here when it is not the live state, so the judged view is parked.
            let judged = host_board
                .into_judged_on()
                .is_some()
                .then(|| Box::new(view.into_owned()));
            AuraHostPostReplaceOutcome::NeedsHost {
                controller,
                aura_id: *object_id,
                legal_targets,
                judged,
            }
        }
    }
}

/// One shared terminal for a replaced zone change that may surface an Aura
/// host choice.
pub(crate) enum AuraAwareZoneDelivery {
    Completed(ZoneMoveCompletion),
    NeedsChoice(PlayerId),
    /// The entry was delivered and `WaitingFor::ReturnAsAuraTarget` is parked.
    NeedsAuraHostChoice,
}

/// CR 303.4f + CR 303.4g + CR 614.6: deliver one already-approved battlefield
/// entry with the shared Aura-host consult, then the ordinary zone-delivery
/// tail. The single seam both the legacy mover and the staged batch use.
#[allow(clippy::too_many_arguments)]
pub(crate) fn deliver_replaced_zone_change_with_aura_host(
    state: &mut GameState,
    obj_id: ObjectId,
    member: ObjectIncarnationRef,
    mut event: ProposedEvent,
    source_id: Option<ObjectId>,
    duration: Option<&Duration>,
    exile_controller: Option<PlayerId>,
    track_exiled_by_source: bool,
    attack_seat: PausedEntryAttackSeat,
    explicit_library_index: Option<usize>,
    mut owner: Option<MemberDeliveryOwner>,
    events: &mut Vec<GameEvent>,
) -> AuraAwareZoneDelivery {
    let host = consult_aura_host_post_replace(state, &mut event, source_id);
    // CR 303.4g + CR 614.6: retain entry work only when delivery or a host
    // choice remains possible; an impossible Aura entry drops both pieces.
    let retained_snapshot = owner
        .as_mut()
        .and_then(|owner| owner.population_devour_snapshot.take());
    let retained_drain = owner
        .as_mut()
        .and_then(|owner| owner.approved_post_replacement.take());
    if matches!(
        host,
        AuraHostPostReplaceOutcome::Deliver { .. } | AuraHostPostReplaceOutcome::NeedsHost { .. }
    ) {
        let had_snapshot = retained_snapshot.is_some();
        if let Some(snapshot) = retained_snapshot {
            state.push_devour_change_zone_snapshot(snapshot);
        }
        if let Some(drain) = retained_drain {
            state.resolution_stack.push_post_replacement(drain);
        }
        if had_snapshot {
            debug_assert!(state.active_devour_eligible_snapshot().is_some());
        }
    }
    // CR 614.12: the view the host was judged on goes to delivery's attach, so
    // the entry is projected once.
    let (judged, pending_host) = match host {
        AuraHostPostReplaceOutcome::Deliver { judged } => (judged, None),
        AuraHostPostReplaceOutcome::Remained => {
            return AuraAwareZoneDelivery::Completed(ZoneMoveCompletion::Remained);
        }
        AuraHostPostReplaceOutcome::UnhostedOwnersGraveyard => {
            // CR 303.4g + CR 614.6: the approved battlefield entry never
            // happens and the graveyard placement that replaces it is a FRESH,
            // never-consulted event — so it routes through the pipeline rather
            // than being written as a destination rewrite of the already-
            // approved event. A board-wide `Moved` graveyard→exile redirect
            // (Rest in Peace / Leyline of the Void) therefore fires on it. The
            // already-applied set rides along so no replacement can be spent
            // twice.
            let applied = event.applied_set().clone();
            return match move_batch_member_with_terminal(
                state,
                ZoneMoveRequest::effect(obj_id, Zone::Graveyard, source_id.unwrap_or(obj_id))
                    .with_replacement_applied(applied),
                attack_seat,
                owner,
                &[],
                events,
            ) {
                ZoneMoveTerminalResult::Completed(completion) => {
                    AuraAwareZoneDelivery::Completed(completion)
                }
                ZoneMoveTerminalResult::NeedsChoice(player) => {
                    AuraAwareZoneDelivery::NeedsChoice(player)
                }
                ZoneMoveTerminalResult::NeedsAuraAttachmentChoice => {
                    AuraAwareZoneDelivery::NeedsAuraHostChoice
                }
            };
        }
        AuraHostPostReplaceOutcome::NeedsHost {
            controller,
            aura_id,
            legal_targets,
            judged,
        } => (None, Some((controller, aura_id, legal_targets, judged))),
    };

    let delivery_start = events.len();
    match deliver_replaced_batch_member(
        state,
        event,
        source_id,
        duration,
        exile_controller,
        track_exiled_by_source,
        PostReplacementDrainOwner::DeliveryTail,
        attack_seat,
        explicit_library_index,
        owner,
        DeliveryAttachView::HostChecked(judged),
        events,
    ) {
        ZoneDeliveryResult::Done => {}
        ZoneDeliveryResult::NeedsChoice(player) => {
            return AuraAwareZoneDelivery::NeedsChoice(player);
        }
    }
    if let Some((controller, aura_id, legal_targets, judged)) = pending_host {
        // CR 101.2 + CR 614.17: a "can't enter the battlefield" effect
        // (Weathered Runestone, Grafdigger's Cage) takes precedence, so the
        // delivery can complete with the Aura still in its origin zone. The host
        // choice is only offered for an Aura that actually entered: a refused
        // return settles here with no prompt, attachment, or `Attached` event
        // (CR 603.2g: nothing occurred to trigger observers).
        let completion = zone_move_completion_from_delivery(member, &events[delivery_start..]);
        if completion != ZoneMoveCompletion::Moved {
            return AuraAwareZoneDelivery::Completed(completion);
        }
        // CR 303.4f + CR 614.12: hosts judged on a board other than the live
        // state park the judged view, so the resume
        // (`attach_chosen_entering_aura_host`) gates the chosen host on the
        // same board, rebuilt from the paused group.
        if let Some(entrant) = judged {
            state.entering_aura_authority = Some(EnteringAuraAuthority { aura_id, entrant });
        }
        state.waiting_for = WaitingFor::ReturnAsAuraTarget {
            player: controller,
            source_id: source_id.unwrap_or(aura_id),
            returned_id: aura_id,
            legal_targets,
            pending_effect: Box::new(ResolvedAbility::new(
                Effect::Attach {
                    attachment: TargetFilter::SelfRef,
                    target: TargetFilter::Any,
                    // Aura-attachment delivery: the entering Aura is the
                    // attachment; only its host is chosen here.
                    selection: AttachSelection::AtResolution {
                        count: AttachCardinality::One,
                    },
                },
                Vec::new(),
                source_id.unwrap_or(aura_id),
                controller,
            )),
        };
        return AuraAwareZoneDelivery::NeedsAuraHostChoice;
    }
    AuraAwareZoneDelivery::Completed(zone_move_completion_from_delivery(
        member,
        &events[delivery_start..],
    ))
}

/// Disposition of an object that has just become an Aura while already on the
/// battlefield (the copy path — see [`resolve_entering_aura_attachment`]).
///
/// `Attached` and `NoLegalHost` are deliberately distinct even though neither
/// raises a prompt: CR 303.4g gives the no-host case its OWN rule ("the Aura
/// remains in its current zone … If the Aura is a token, it isn't created"),
/// which a caller that can still decline to create the entrant must be able to
/// act on. Collapsing them loses exactly that information.
pub(crate) enum EnteringAuraAttachment {
    /// The object is not an Aura needing attachment (not an Aura, an Aura that's
    /// also a creature per CR 303.4d, or already attached).
    NotApplicable,
    /// CR 303.4f: attachment resolved without a player choice — the sole legal
    /// host was auto-attached.
    Attached,
    /// CR 303.4g: there is no legal object or player for the Aura to enchant.
    /// The Aura was left unattached; what that means is the caller's decision
    /// (see the callers' own CR 303.4g/CR 704.5m rationale).
    NoLegalHost,
    /// CR 303.4f: multiple legal hosts, so the controller must choose one.
    NeedsChoice {
        controller: PlayerId,
        legal_targets: Vec<TargetRef>,
    },
}

/// CR 303.4f + CR 303.4g: Resolve the enter-time attachment for an object that
/// has BECOME an Aura while already on the battlefield.
///
/// The normal aura entry attaches during `move_object`, before the permanent is
/// on the battlefield, via the entry event's `attach_to` slot (see the
/// `consult_aura_host_post_replace` consult). A
/// permanent that enters as a plain enchantment and only becomes an Aura when
/// its `BecomeCopy` replacement resolves (Copy Enchantment, Estrid's Invocation)
/// never passed through that slot — `BecomeCopy` is realized post-entry — so its
/// attachment is resolved here, once the copy is realized and layers are
/// flushed.
///
/// CR 303.4f: because the Aura is entering by a means other than resolving as an
/// Aura spell and the effect doesn't specify a host, its controller chooses what
/// it enchants. CR 303.4g: with no legal host the Aura can't enter — this
/// function reports that as [`EnteringAuraAttachment::NoLegalHost`] and leaves
/// the object untouched, because only the CALLER knows whether the entrant can
/// still be withheld (a token that isn't created) or has already entered and is
/// therefore the CR 704.5m unattached-Aura SBA's problem.
///
/// Composed from [`entering_aura_hosts`] (decide) and
/// [`apply_entering_aura_hosts`] (act), which a caller that must interpose an
/// irreversible step between the two — the liminal token path, whose CR 733
/// birth journal append is append-only and must not be written for a token CR
/// 303.4g says isn't created — invokes separately.
pub(crate) fn resolve_entering_aura_attachment(
    state: &mut GameState,
    object_id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> EnteringAuraAttachment {
    // CR 303.4f + CR 614.12a: the Aura became an Aura (or settled its host
    // choice) after entering, possibly in a batch that has since delivered
    // its other members — judge its hosts on the pre-entry board of the
    // paused entry that holds it, or the live board for a lone entry.
    let hosts = entering_aura_hosts_paused_entry(state, object_id);
    apply_entering_aura_hosts(state, object_id, hosts, events)
}

/// The legal hosts an entering Aura may be attached to, decided but NOT applied.
///
/// `Hosts::legal_targets` may be empty — that IS the CR 303.4g case, and it is
/// reported rather than acted on so a caller can answer CR 303.4g's "if the Aura
/// is a token, it isn't created" BEFORE taking any step it cannot take back.
pub(crate) enum EnteringAuraHosts {
    /// Same disposition as [`EnteringAuraAttachment::NotApplicable`].
    NotApplicable,
    Hosts {
        controller: PlayerId,
        legal_targets: Vec<TargetRef>,
        /// CR 614.12: the object whose characteristics `legal_targets` was
        /// decided against, carried so the act half can judge CR 701.3a legality
        /// against the SAME object rather than re-deriving it from the id.
        entrant: EnteringAuraEntrant,
        /// CR 303.4f + CR 614.12: the board `legal_targets` was decided on, when
        /// it is not the live state (a token of the same batch had already
        /// entered); the act half gates its attach on it.
        judged_on: Option<Box<GameState>>,
    },
}

/// CR 614.12: which object an entering Aura's attachment legality is judged
/// against — the decide half's finding, carried to the act half.
///
/// The two halves are separated by at least a function boundary and, on the
/// multi-host route, by a player-choice pause. Deriving the attachment side
/// twice is what let them disagree: CR 303.4f offers a host that is legal for
/// the Aura AS IT ENTERS, and CR 701.3b silently no-ops an attach at a host the
/// gate then judges illegal. Naming the authority instead of re-deriving it
/// makes that disagreement unrepresentable.
#[derive(Debug, Clone)]
pub(crate) enum EnteringAuraEntrant {
    /// The object stored under the Aura's id already IS the entrant, so the act
    /// half reads it LIVE. Deliberately not a snapshot: for these seams the
    /// permanent is already on the battlefield with its final characteristics,
    /// and a stale clone could only mask a legitimate mid-flight change.
    Stored,
    /// The stored object is not the entrant yet — the deciding seam supplied a
    /// projection (a CR 707.9 copy exception applied by a later seam, or a
    /// liminal entry whose id still holds the pre-entry component). The act half
    /// must use it, or it will judge a different object than the chooser was
    /// offered.
    Projected(Box<GameObject>),
}

impl EnteringAuraEntrant {
    /// The borrowed view the CR 701.3a legality gate consumes.
    fn authority(&self) -> crate::game::effects::attach::AttachmentAuthority<'_> {
        match self {
            Self::Stored => crate::game::effects::attach::AttachmentAuthority::Stored,
            Self::Projected(entrant) => {
                crate::game::effects::attach::AttachmentAuthority::Projected(entrant)
            }
        }
    }
}

/// Decide half of [`resolve_entering_aura_attachment`] — pure with respect to
/// the game state. `co_entrants` are the tokens entering in the same batch
/// (CR 614.12 + CR 111.1), which are never hosts and whose continuous effects
/// do not apply to the hosts. Known gap: the entering token Aura's own
/// characteristics (colors, types, enchant ability) are still read from its live
/// object, where an earlier token of the same batch can apply a static.
pub(crate) fn entering_aura_hosts(
    state: &GameState,
    object_id: ObjectId,
    co_entrants: &[ObjectId],
) -> EnteringAuraHosts {
    // CR 614.12: a LIVE liminal entry means the id's stored object is not the
    // entrant (a meld's exiled front face, a token whose body is still parked),
    // so the projection has to travel to the act half as well — the same class
    // of decide/act disagreement the copy-token seam hits. No production caller
    // of this function reaches it with a live entry today (the liminal token
    // seam removes its entry before consulting, and every
    // `resolve_entering_aura_attachment` caller runs on a realized battlefield
    // permanent), so this arm closes the class rather than fixing a live bug.
    if let Some(entry) = state.liminal_entries.get(&object_id) {
        let entrant = entry.object.projected().clone();
        return entering_aura_hosts_projected(state, object_id, &entrant, co_entrants);
    }
    let Some(entrant) = state.objects.get(&object_id) else {
        return EnteringAuraHosts::NotApplicable;
    };
    entering_aura_hosts_with(
        state,
        object_id,
        entrant,
        || AuraHostBoard::for_token_batch(state, object_id, co_entrants),
        // Read live by the act half: for these seams the stored object IS the
        // entrant, and this preserves their exact pre-existing behaviour.
        EnteringAuraEntrant::Stored,
    )
}

/// CR 614.12: [`entering_aura_hosts`] against an explicitly supplied projection
/// of the ENTRANT.
///
/// The non-liminal copy-token seam owns a projection its stored object does not
/// match yet: on that path the CR 707.9b/9c "except …" exceptions are applied by
/// a later, unjournaled seam (`apply_token_modifications`), so the object under
/// this id still carries the UNMODIFIED copied body. An exception that adds or
/// removes `Creature` (CR 303.4d), adds or removes the `Aura` subtype, or changes
/// the entrant's colors (CR 702.16c protection) flips this verdict — and a wrong
/// verdict here is a token silently never created (CR 303.4g). The liminal seam
/// folds the same exceptions BEFORE its own consult, so passing the projection is
/// what makes the two seams agree on what the entrant is.
pub(crate) fn entering_aura_hosts_projected(
    state: &GameState,
    object_id: ObjectId,
    entrant: &GameObject,
    co_entrants: &[ObjectId],
) -> EnteringAuraHosts {
    entering_aura_hosts_with(
        state,
        object_id,
        entrant,
        || AuraHostBoard::for_token_batch(state, object_id, co_entrants),
        // The whole point of the projected entry point: the act half must judge
        // CR 701.3a legality against this object, not against the id's stored
        // one, or CR 303.4f can offer a host CR 701.3b then refuses to attach to.
        EnteringAuraEntrant::Projected(Box::new(entrant.clone())),
    )
}

/// CR 303.4f + CR 614.12 + CR 614.12a: the board a paused entry's Aura host
/// is judged on, rebuilt from the carriers that still hold the entry: a
/// token's batch ledger (`last_created_token_ids`, which the pause wrote), or
/// a card's paused logical zone-change group. The live board when no paused
/// entry holds the Aura (a lone entry has no co-entrants).
fn paused_entry_aura_board<'s>(state: &'s GameState, entrant: &GameObject) -> AuraHostBoard<'s> {
    // CR 303.4f: the entrant consulted for token status IS the Aura whose
    // hosts are judged — its identity is derived from that one object, never
    // a separately supplied id that could disagree with it.
    let aura_id = entrant.id;
    if entrant.is_token {
        let co_entrants = crate::game::effects::token_copy::copy_token_co_entrants(
            state,
            aura_id,
            &state.last_created_token_ids,
        );
        return AuraHostBoard::for_token_batch(state, aura_id, &co_entrants);
    }
    let co_entrants = state
        .resolution_stack
        .paused_owner_group_of(aura_id)
        .and_then(|group| CoEntrants::for_entrant(group.announced_members(), aura_id));
    AuraHostBoard::for_entry(state, aura_id, co_entrants.as_deref())
}

/// CR 303.4f + CR 614.12a: [`entering_aura_hosts`] for an Aura realized only
/// after its entry paused (an as-enters copy, or an Aura whose entry choice
/// settled after the move): judged on [`paused_entry_aura_board`], so a
/// permanent that entered in the same event is never a host even though this
/// consult runs after the batch delivered it.
pub(crate) fn entering_aura_hosts_paused_entry(
    state: &GameState,
    object_id: ObjectId,
) -> EnteringAuraHosts {
    if let Some(entry) = state.liminal_entries.get(&object_id) {
        let entrant = entry.object.projected();
        return entering_aura_hosts_with(
            state,
            object_id,
            entrant,
            || paused_entry_aura_board(state, entrant),
            EnteringAuraEntrant::Projected(Box::new(entrant.clone())),
        );
    }
    let Some(entrant) = state.objects.get(&object_id) else {
        return EnteringAuraHosts::NotApplicable;
    };
    entering_aura_hosts_with(
        state,
        object_id,
        entrant,
        || paused_entry_aura_board(state, entrant),
        EnteringAuraEntrant::Stored,
    )
}

/// CR 303.4f + CR 614.12 + CR 707.5: [`entering_aura_hosts_paused_entry`] for
/// an Aura realized by an as-enters copy. The copy's characteristics are
/// re-derived on the pre-event board — the entrant transplanted onto it and
/// layers flushed there — so a co-entrant delivered earlier (Mycosynth
/// Lattice making every permanent colorless) cannot recolor the realized
/// Aura live and flip a protection check (CR 702.16c) that CR 614.12 requires
/// on the board before the event. The projected entrant rides the
/// [`EnteringAuraEntrant::Projected`] authority into the act half, so the
/// attachment is judged against the same object the hosts were offered for.
/// Liminal entrants and non-copy entrants keep the paused-entry read; token
/// copies are consulted on their own pre-creation seams
/// (`effects::token` / `effects::token_copy`).
pub(crate) fn entering_aura_hosts_paused_copy(
    state: &GameState,
    object_id: ObjectId,
) -> EnteringAuraHosts {
    if state.liminal_entries.contains_key(&object_id) {
        return entering_aura_hosts_paused_entry(state, object_id);
    }
    let Some(entrant) = state.objects.get(&object_id) else {
        return EnteringAuraHosts::NotApplicable;
    };
    if entrant.is_token || entrant.layer1_copy_effect.is_none() {
        return entering_aura_hosts_paused_entry(state, object_id);
    }
    // CR 303.4f: only an Aura with an enchant filter has a host question.
    // Check early to avoid building the host board and flushing layers for
    // non-Aura copies (e.g., Echoing Deeps copying a Forest).
    if aura_enchant_filter_of(entrant).is_none() {
        return EnteringAuraHosts::NotApplicable;
    }
    let host_board = paused_entry_aura_board(state, entrant);
    if matches!(host_board.board, std::borrow::Cow::Borrowed(_)) {
        // No co-entrant board to project onto: the live read is the pre-event
        // read, characteristics included.
        return entering_aura_hosts_paused_entry(state, object_id);
    }
    let never_hosts = host_board.never_hosts.clone();
    let mut board = host_board.board.into_owned();
    // CR 614.12: transplant the realized entrant onto the pre-event board and
    // re-derive its characteristics there. The board clone carries the live
    // copy effect, so the flush stamps the copied values under the pre-event
    // statics only.
    match board.objects.get_mut(&object_id) {
        Some(obj) => {
            obj.phase_status = crate::game::game_object::PhaseStatus::PhasedIn;
            obj.zone = Zone::Battlefield;
            obj.attached_to = None;
        }
        None => {
            let mut placed = entrant.clone();
            placed.zone = Zone::Battlefield;
            placed.attached_to = None;
            board.objects.insert(object_id, placed);
        }
    }
    crate::game::layers::mark_layers_full(&mut board);
    crate::game::layers::flush_layers(&mut board);
    let Some(projected) = board.objects.get(&object_id).cloned() else {
        return EnteringAuraHosts::NotApplicable;
    };
    entering_aura_hosts_with(
        state,
        object_id,
        &projected,
        || AuraHostBoard {
            board: std::borrow::Cow::Owned(board),
            never_hosts,
        },
        EnteringAuraEntrant::Projected(Box::new(projected.clone())),
    )
}

/// Shared body of [`entering_aura_hosts`], [`entering_aura_hosts_projected`],
/// and [`entering_aura_hosts_paused_entry`], parameterized by how the pre-entry
/// board is built and which object the act half must judge legality against.
fn entering_aura_hosts_with<'s>(
    state: &'s GameState,
    object_id: ObjectId,
    entrant: &GameObject,
    make_host_board: impl FnOnce() -> AuraHostBoard<'s>,
    authority: EnteringAuraEntrant,
) -> EnteringAuraHosts {
    let Some(enchant_filter) = aura_enchant_filter_of(entrant) else {
        return EnteringAuraHosts::NotApplicable;
    };
    // Existence and battlefield residency are read from the STORED object: they
    // are facts about where the entrant is, which no projection may override.
    let Some(obj) = state.objects.get(&object_id) else {
        return EnteringAuraHosts::NotApplicable;
    };
    // CR 303.4 + CR 704.5m: entry-time attachment only applies to an Aura that is
    // actually on the battlefield. Defensive guard — if an intermediate entry
    // trigger or replacement moved the realized copy off the battlefield before
    // this runs (it is the LAST step of `finish_copy_target_choice_entry`),
    // attaching it or prompting for a host of a non-battlefield Aura would be
    // invalid state; do nothing and let it resolve wherever it now lives.
    if obj.zone != Zone::Battlefield {
        return EnteringAuraHosts::NotApplicable;
    }
    // Only resolve entry attachment for an as-yet-unattached Aura; a copy that
    // was already attached by some other effect must not be re-homed here.
    if obj.attached_to.is_some() {
        return EnteringAuraHosts::NotApplicable;
    }
    // CR 303.4f: "that player" is the entrant's controller — read from the
    // projection, which is where a controller-changing entry effect lands first.
    let controller = entrant.controller;
    // CR 303.4f + CR 614.12: judged on the board before the entry event; a
    // permanent entering at the same time is never a host. Built only after
    // confirming the entrant is an unattached battlefield Aura so non-Aura
    // entrants never clone or flush a pre-entry board.
    let host_board = make_host_board();
    EnteringAuraHosts::Hosts {
        legal_targets: legal_aura_attachment_targets(
            &host_board,
            object_id,
            Some(entrant),
            controller,
            &enchant_filter,
        ),
        controller,
        entrant: authority,
        judged_on: host_board.into_judged_on(),
    }
}

/// Act half of [`resolve_entering_aura_attachment`]: attach the sole legal host
/// (CR 303.4f), or report the disposition the caller must handle.
///
/// CR 303.4f + CR 701.3b: every attach below goes through the decide half's
/// [`EnteringAuraEntrant`]. The act half must not re-derive the attachment's
/// characteristics from `object_id` — on the non-liminal copy-token seam that id
/// still holds the pre-exception body, so a re-derived CR 701.3a gate can reject
/// a host CR 303.4f legally offered and (CR 701.3b) no-op the attach, leaving the
/// Aura for the CR 704.5m sweep.
pub(crate) fn apply_entering_aura_hosts(
    state: &mut GameState,
    object_id: ObjectId,
    hosts: EnteringAuraHosts,
    events: &mut Vec<GameEvent>,
) -> EnteringAuraAttachment {
    // Any authority parked by an earlier entering-Aura decision is spent or
    // stale by the time another one is being ACTED on: the only way to reach
    // this function with one parked is to have resumed past that pause (which
    // takes it) or to have abandoned it. Cleared here rather than at the pause
    // so no path can leave one behind.
    state.entering_aura_authority = None;
    let EnteringAuraHosts::Hosts {
        controller,
        legal_targets,
        entrant,
        judged_on,
    } = hosts
    else {
        return EnteringAuraAttachment::NotApplicable;
    };
    // CR 303.4f + CR 614.12: hosts judged on a board other than the live state
    // are attached on that board's gates, against the judged entrant (a
    // `Stored` one is the live object now).
    if let Some(judged_on) = judged_on {
        let judged_entrant = match entrant {
            EnteringAuraEntrant::Projected(entrant) => Some(entrant),
            EnteringAuraEntrant::Stored => state.objects.get(&object_id).cloned().map(Box::new),
        };
        let Some(judged_entrant) = judged_entrant else {
            return EnteringAuraAttachment::NotApplicable;
        };
        return match legal_targets.as_slice() {
            // CR 303.4g: no legal object or player to enchant.
            [] => EnteringAuraAttachment::NoLegalHost,
            [sole] => {
                if crate::game::effects::attach::attach_entering_aura_judged_on(
                    state,
                    &judged_on,
                    object_id,
                    sole,
                    crate::game::effects::attach::AttachmentAuthority::Projected(&judged_entrant),
                    events,
                ) {
                    EnteringAuraAttachment::Attached
                } else {
                    EnteringAuraAttachment::NoLegalHost
                }
            }
            _ => {
                // CR 303.4f: the resume rebuilds this board from the batch
                // ledger, so the judged entrant is parked for it.
                state.entering_aura_authority = Some(EnteringAuraAuthority {
                    aura_id: object_id,
                    entrant: judged_entrant,
                });
                EnteringAuraAttachment::NeedsChoice {
                    controller,
                    legal_targets,
                }
            }
        };
    }
    match legal_targets.as_slice() {
        // CR 303.4g: no legal object or player to enchant — report it and let the
        // caller decide the entrant's fate.
        [] => EnteringAuraAttachment::NoLegalHost,
        [TargetRef::Object(id)] => {
            if crate::game::effects::attach::attach_to_with_authority_and_events(
                state,
                object_id,
                *id,
                entrant.authority(),
                events,
            ) {
                EnteringAuraAttachment::Attached
            } else {
                EnteringAuraAttachment::NoLegalHost
            }
        }
        [TargetRef::Player(id)] => {
            if crate::game::effects::attach::attach_to_player_with_authority_and_events(
                state,
                object_id,
                *id,
                entrant.authority(),
                events,
            ) {
                EnteringAuraAttachment::Attached
            } else {
                EnteringAuraAttachment::NoLegalHost
            }
        }
        _ => {
            // CR 303.4f: the choice returns to the event loop, so the entrant has
            // to outlive this stack frame for the resume path's gate. Only a
            // genuine projection is parked — a `Stored` authority would freeze a
            // snapshot the resume path is better off reading live, and parking
            // nothing is exactly the pre-existing behaviour every non-projected
            // seam (Copy Enchantment's `BecomeCopy`, `ReturnAsAura`, the plain
            // ZoneChange entry) already has.
            if let EnteringAuraEntrant::Projected(entrant) = entrant {
                state.entering_aura_authority = Some(EnteringAuraAuthority {
                    aura_id: object_id,
                    entrant,
                });
            }
            EnteringAuraAttachment::NeedsChoice {
                controller,
                legal_targets,
            }
        }
    }
}

/// CR 303.4f + CR 701.3b: attach an entering Aura to the host its controller
/// chose, judged against the entrant the choice was offered for, recording
/// `GameEvent::Unattached` and `GameEvent::Attached` into `events`.
///
/// Returns `true` if the attachment succeeded.
pub(crate) fn attach_chosen_entering_aura_host(
    state: &mut GameState,
    aura_id: ObjectId,
    chosen: &TargetRef,
    events: &mut Vec<GameEvent>,
) -> bool {
    // Taken unconditionally: a parked authority belongs to exactly one pause, so
    // whichever pause is resuming, it must not survive into a later one. It is
    // then honoured only for the Aura it was parked for.
    let parked = state
        .entering_aura_authority
        .take()
        .filter(|authority| authority.aura_id == aura_id)
        .map(|authority| authority.entrant);
    // CR 101.2 + CR 603.2g: defense in depth for the delivered-entry gate — an
    // Aura that did not actually enter the battlefield (a refused "can't enter"
    // return) is never attached, so no graph edit or `Attached` event occurs.
    if !state
        .objects
        .get(&aura_id)
        .is_some_and(|obj| obj.zone == Zone::Battlefield)
    {
        return false;
    }
    // CR 303.4f + CR 614.12: a parked entrant whose hosts were judged on a board
    // other than the live state is attached on that board's gates, so nothing a
    // co-entrant did vetoes the chosen host. A prompt offered on the live board
    // parks nothing for it and keeps the live attach.
    if let Some(entrant) = parked.as_deref() {
        if let Some(judged_on) = paused_entry_judged_on(state, aura_id) {
            return crate::game::effects::attach::attach_entering_aura_judged_on(
                state,
                &judged_on,
                aura_id,
                chosen,
                crate::game::effects::attach::AttachmentAuthority::Projected(entrant),
                events,
            );
        }
    }
    let entrant = parked.map_or(EnteringAuraEntrant::Stored, EnteringAuraEntrant::Projected);
    crate::game::effects::attach::attach_target_with_authority_and_events(
        state,
        aura_id,
        chosen,
        entrant.authority(),
        events,
    )
}

/// CR 303.4f + CR 614.12: the board a paused entering Aura's hosts were judged
/// on, rebuilt at its host-choice resume from the carriers that still hold its
/// entry: a token's batch ledger (`last_created_token_ids`, which the pause
/// wrote), or a card's paused logical zone-change group. `None` when that board
/// is the live state, or no paused entry holds the Aura.
fn paused_entry_judged_on(state: &GameState, aura_id: ObjectId) -> Option<Box<GameState>> {
    let entrant = state.objects.get(&aura_id)?;
    paused_entry_aura_board(state, entrant).into_judged_on()
}

#[cfg(test)]
mod entering_aura_attachment_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, ChosenAttribute, ControllerRef,
        PostReplacementContinuation, QuantityExpr, ReplacementDefinition, TypeFilter, TypedFilter,
    };
    use crate::types::card_type::CoreType;
    use crate::types::game_state::{
        PostReplacementDrain, PostReplacementDrainStack, ResidentDrainPolicy,
    };
    use crate::types::identifiers::CardId;
    use crate::types::keywords::Keyword;
    use crate::types::keywords::ProtectionTarget;
    use crate::types::replacements::ReplacementEvent;
    use crate::types::statics::StaticMode;

    const P0: PlayerId = PlayerId(0);
    const P1: PlayerId = PlayerId(1);

    fn creature(state: &mut GameState, controller: PlayerId, name: &str) -> ObjectId {
        let id = create_object(
            state,
            CardId(90_100),
            controller,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).expect("just created");
        obj.card_types.core_types.push(CoreType::Creature);
        obj.base_card_types = obj.card_types.clone();
        obj.power = Some(1);
        obj.toughness = Some(1);
        id
    }

    /// An unattached Aura token on the battlefield with `enchant creature`,
    /// controlled by `controller`.
    fn aura(state: &mut GameState, controller: PlayerId, enchant: TargetFilter) -> ObjectId {
        let id = create_object(
            state,
            CardId(90_200),
            controller,
            "Test Aura".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).expect("just created");
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Aura".to_string());
        obj.base_card_types = obj.card_types.clone();
        obj.is_token = true;
        obj.keywords.push(Keyword::Enchant(enchant));
        obj.base_keywords = obj.keywords.clone();
        id
    }

    fn enchant_creature() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature))
    }

    /// CR 303.4d: an Aura that's also a creature can't enchant anything, so
    /// entry-time attachment does not apply to it at all. This is the arm that
    /// must NOT be folded into CR 303.4g — the entrant is still created.
    #[test]
    fn an_aura_creature_is_not_applicable() {
        let mut state = GameState::new_two_player(1);
        creature(&mut state, P0, "Host");
        let id = aura(&mut state, P0, enchant_creature());
        state
            .objects
            .get_mut(&id)
            .expect("aura")
            .card_types
            .core_types
            .push(CoreType::Creature);

        assert!(matches!(
            resolve_entering_aura_attachment(&mut state, id, &mut Vec::new()),
            EnteringAuraAttachment::NotApplicable
        ));
    }

    /// CR 303.4g: zero legal hosts is its OWN verdict, distinct from `Attached`.
    /// Reported, not acted on — the object is left exactly as it was so the
    /// caller can still decline to create it.
    #[test]
    fn no_legal_host_is_reported_and_nothing_is_attached() {
        let mut state = GameState::new_two_player(1);
        let id = aura(&mut state, P0, enchant_creature());

        assert!(matches!(
            resolve_entering_aura_attachment(&mut state, id, &mut Vec::new()),
            EnteringAuraAttachment::NoLegalHost
        ));
        assert!(
            state.objects[&id].attached_to.is_none(),
            "CR 303.4g: the no-host verdict must not attach anything"
        );
        assert!(
            state.objects.contains_key(&id),
            "the decision seam does not itself un-create the entrant — that is the caller's call"
        );
    }

    /// CR 303.4f: one legal host is not a choice — attach it, and say so with a
    /// verdict distinct from "there was nothing to attach to".
    #[test]
    fn a_sole_legal_host_is_attached() {
        let mut state = GameState::new_two_player(1);
        let host = creature(&mut state, P0, "Host");
        let id = aura(&mut state, P0, enchant_creature());
        let mut events = Vec::new();

        assert!(matches!(
            resolve_entering_aura_attachment(&mut state, id, &mut events),
            EnteringAuraAttachment::Attached
        ));
        assert_eq!(
            state.objects[&id].attached_to,
            Some(crate::game::game_object::AttachTarget::Object(host))
        );
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::Attached {
                attachment_id,
                target: TargetRef::Object(h)
            } if *attachment_id == id && *h == host
        )));
    }

    /// CR 303.4f: more than one legal host IS a choice.
    #[test]
    fn multiple_legal_hosts_need_a_choice() {
        let mut state = GameState::new_two_player(1);
        let host_a = creature(&mut state, P0, "Host A");
        let host_b = creature(&mut state, P0, "Host B");
        let id = aura(&mut state, P0, enchant_creature());

        let EnteringAuraAttachment::NeedsChoice {
            controller,
            legal_targets,
        } = resolve_entering_aura_attachment(&mut state, id, &mut Vec::new())
        else {
            panic!("two legal hosts must produce a choice");
        };
        assert_eq!(controller, P0);
        assert_eq!(
            legal_targets,
            vec![TargetRef::Object(host_a), TargetRef::Object(host_b)]
        );
        assert!(
            state.objects[&id].attached_to.is_none(),
            "an unanswered choice attaches nothing"
        );
    }

    /// CR 303.4f: "that player" is the player the Aura is entering under the
    /// control of. It is read off the OBJECT, never off the active player — which
    /// is what makes an opponent-controlled copy token prompt its own controller.
    #[test]
    fn entering_aura_hosts_reports_the_objects_own_controller() {
        let mut state = GameState::new_two_player(1);
        state.active_player = P0;
        creature(&mut state, P1, "Their A");
        creature(&mut state, P1, "Their B");
        // The Aura is P1's; a controller-scoped enchant ability therefore binds
        // to P1's creatures even though P0 is the active player.
        let id = aura(
            &mut state,
            P1,
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
        );

        let EnteringAuraHosts::Hosts {
            controller,
            legal_targets,
            entrant,
            ..
        } = entering_aura_hosts(&state, id, &[])
        else {
            panic!("an unattached Aura on the battlefield has a host verdict");
        };
        assert!(
            matches!(entrant, EnteringAuraEntrant::Stored),
            "no liminal entry and no supplied projection: the act half must read \
             the stored object live, not a snapshot"
        );
        assert_eq!(
            controller, P1,
            "CR 303.4f: the chooser is the Aura's controller, not the active player"
        );
        assert_eq!(legal_targets.len(), 2);
    }

    /// The decide half is pure: asking twice does not attach anything.
    #[test]
    fn entering_aura_hosts_does_not_mutate() {
        let mut state = GameState::new_two_player(1);
        creature(&mut state, P0, "Host");
        let id = aura(&mut state, P0, enchant_creature());

        let before = state.objects[&id].clone();
        let _ = entering_aura_hosts(&state, id, &[]);
        let _ = entering_aura_hosts(&state, id, &[]);
        assert_eq!(state.objects[&id].attached_to, before.attached_to);
        assert_eq!(state.objects[&id].timestamp, before.timestamp);
    }

    /// An unattached card-backed Aura in `zone`, with `enchant creature`.
    fn card_aura(state: &mut GameState, controller: PlayerId, zone: Zone) -> ObjectId {
        let id = create_object(
            state,
            CardId(90_300),
            controller,
            "Card Aura".to_string(),
            zone,
        );
        let obj = state.objects.get_mut(&id).expect("just created");
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Aura".to_string());
        obj.base_card_types = obj.card_types.clone();
        obj.keywords.push(Keyword::Enchant(enchant_creature()));
        obj.base_keywords = obj.keywords.clone();
        id
    }

    // CR 303.4g + CR 614.6: an impossible Aura entry cannot execute retained
    // replacement work. Deliver and the pending-host choice must both keep it.
    #[test]
    fn aura_host_remained_drops_retained_drain_and_population_snapshot() {
        for (origin, host_count) in [
            (Zone::Graveyard, 0),
            (Zone::Stack, 0),
            (Zone::Graveyard, 1),
            (Zone::Graveyard, 2),
        ] {
            let mut state = GameState::new_two_player(8);
            let aura = card_aura(&mut state, P0, origin);
            let hosts: Vec<_> = (0..host_count)
                .map(|_| creature(&mut state, P0, "Host"))
                .collect();
            let member = ObjectIncarnationRef::from_object(&state.objects[&aura]);
            let group = state
                .allocate_logical_zone_change_group(&ZoneChangeAnnouncement::all(
                    &[aura],
                    Zone::Battlefield,
                ))
                .logical_group_id;
            let event = ProposedEvent::zone_change(aura, origin, Zone::Battlefield, Some(aura));
            let mut drains = PostReplacementDrainStack::default();
            assert!(drains.install(
                PostReplacementDrain::ready(PostReplacementContinuation::Resolved(Box::new(
                    ResolvedAbility::new(
                        Effect::GainLife {
                            amount: QuantityExpr::Fixed { value: 1 },
                            player: TargetFilter::Controller,
                        },
                        Vec::new(),
                        aura,
                        P0
                    ),
                ))),
                ResidentDrainPolicy::KeepResident
            ));
            let life = state.players[0].life;
            let mut events = Vec::new();
            let result = deliver_replaced_zone_change_with_aura_host(
                &mut state,
                aura,
                member,
                event.clone(),
                Some(aura),
                None,
                None,
                false,
                PausedEntryAttackSeat::DeliverySeat,
                None,
                Some(MemberDeliveryOwner {
                    group,
                    member,
                    expected_event: Some(event),
                    population_devour_snapshot: Some(hosts.iter().copied().collect()),
                    approved_post_replacement: Some(drains),
                    inherited_arrangements: Vec::new(),
                }),
                &mut events,
            );
            if host_count == 0 {
                let expected = if origin == Zone::Stack {
                    Zone::Graveyard
                } else {
                    origin
                };
                assert_eq!(state.objects[&aura].zone, expected);
                assert_eq!(state.players[0].life, life);
                assert!(state.resolution_stack.is_empty());
                assert!(matches!(
                    result,
                    AuraAwareZoneDelivery::Completed(
                        ZoneMoveCompletion::Remained | ZoneMoveCompletion::Moved
                    )
                ));
                assert!(!events.iter().any(|event| matches!(event, GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. } if *object_id == aura)));
            } else {
                assert_eq!(state.objects[&aura].zone, Zone::Battlefield);
                assert_eq!(state.players[0].life, life + 1);
                if host_count == 1 {
                    assert!(matches!(
                        result,
                        AuraAwareZoneDelivery::Completed(ZoneMoveCompletion::Moved)
                    ));
                    assert_eq!(
                        state.objects[&aura].attached_to,
                        Some(AttachTarget::Object(hosts[0]))
                    );
                } else {
                    assert!(matches!(result, AuraAwareZoneDelivery::NeedsAuraHostChoice));
                    assert!(
                        matches!(&state.waiting_for, WaitingFor::ReturnAsAuraTarget { legal_targets, .. }
                        if legal_targets == &hosts.iter().copied().map(TargetRef::Object).collect::<Vec<_>>())
                    );
                }
            }
        }
    }

    /// A Curse-shaped card-backed Aura in `zone`: `enchant player`, so its only
    /// candidate hosts are players.
    fn card_aura_enchanting_players(
        state: &mut GameState,
        controller: PlayerId,
        zone: Zone,
    ) -> ObjectId {
        let id = card_aura(state, controller, zone);
        let obj = state.objects.get_mut(&id).expect("just created");
        obj.name = "Card Curse".to_string();
        obj.keywords = vec![Keyword::Enchant(TargetFilter::Player)];
        obj.base_keywords = obj.keywords.clone();
        id
    }

    /// CR 303.4g: "If the Aura is a token, it isn't created." Token-ness outranks
    /// the origin — a token is never created regardless of which zone the effect
    /// was putting it onto the battlefield from.
    #[test]
    fn a_token_entrant_is_never_created_whatever_its_origin() {
        let mut state = GameState::new_two_player(1);
        let id = aura(&mut state, P0, enchant_creature());
        let entrant = state.objects[&id].clone();

        for from in [Zone::Stack, Zone::Graveyard, Zone::Exile] {
            assert!(matches!(
                unhosted_aura_entry(&entrant, from),
                UnhostedAuraEntry::NotCreated
            ));
        }
    }

    /// CR 303.4g: a card-backed Aura "remains in its current zone, unless that
    /// zone is the stack. In that case, the Aura is put into its owner's
    /// graveyard instead of entering the battlefield."
    ///
    /// Every entrant this authority answers for has a from-zone: it is asked
    /// only from the `ProposedEvent::ZoneChange` entry path. The other entry
    /// path carries a CR 111.1 `LiminalEntrant::Token`, for which the rule's
    /// token clause is the only applicable disposition, so a from-nothing
    /// card-backed entrant is not a state this authority (or the type it is
    /// asked about) can be in.
    #[test]
    fn a_card_backed_entrants_disposition_is_selected_by_its_origin() {
        let mut state = GameState::new_two_player(1);
        let id = card_aura(&mut state, P0, Zone::Graveyard);
        let entrant = state.objects[&id].clone();

        assert!(matches!(
            unhosted_aura_entry(&entrant, Zone::Graveyard),
            UnhostedAuraEntry::RemainInCurrentZone
        ));
        assert!(matches!(
            unhosted_aura_entry(&entrant, Zone::Exile),
            UnhostedAuraEntry::RemainInCurrentZone
        ));
        assert!(matches!(
            unhosted_aura_entry(&entrant, Zone::Stack),
            UnhostedAuraEntry::OwnersGraveyard
        ));
    }

    /// CR 303.4g through the real pipeline: an Aura card put onto the battlefield
    /// from a NON-stack zone with no legal host remains where it was.
    #[test]
    fn unhosted_card_aura_from_a_non_stack_zone_remains_in_that_zone() {
        let mut state = GameState::new_two_player(1);
        let id = card_aura(&mut state, P0, Zone::Graveyard);
        let mut events = Vec::new();

        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(id, Zone::Battlefield, id),
            &mut events,
        );

        assert!(matches!(result, ZoneMoveResult::Done));
        assert_eq!(
            state.objects[&id].zone,
            Zone::Graveyard,
            "CR 303.4g: the Aura remains in its current zone"
        );
        assert!(!state.battlefield.iter().any(|&bid| bid == id));
    }

    /// CR 303.4g's stack exception, through the real pipeline: an Aura put onto
    /// the battlefield FROM THE STACK with no legal host cannot remain there — it
    /// goes to its owner's graveyard instead of entering.
    ///
    /// This is the assertion that flips when the exception is removed: before the
    /// fix this path took the same unconditional `Remained` arm as the graveyard
    /// case above and left the Aura sitting on the stack forever.
    #[test]
    fn unhosted_card_aura_from_the_stack_goes_to_its_owners_graveyard() {
        let mut state = GameState::new_two_player(1);
        let id = card_aura(&mut state, P0, Zone::Stack);
        let mut events = Vec::new();

        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(id, Zone::Battlefield, id),
            &mut events,
        );

        assert!(matches!(result, ZoneMoveResult::Done));
        assert_eq!(
            state.objects[&id].zone,
            Zone::Graveyard,
            "CR 303.4g: a stack-origin unhosted Aura is put into its owner's graveyard"
        );
        assert!(
            state.players[0].graveyard.iter().any(|&gid| gid == id),
            "the owner's graveyard actually holds it"
        );
        assert!(
            !state.battlefield.iter().any(|&bid| bid == id),
            "it is put into the graveyard INSTEAD OF entering the battlefield"
        );
    }

    /// CR 400.7 + CR 603.6a: the CR 303.4g graveyard placement is a real zone
    /// change, so it EMITS a `ZoneChanged` that "whenever a card is put into a
    /// graveyard from anywhere" triggers can see.
    ///
    /// Honest scope: this does NOT discriminate against the destination-rewrite
    /// form this arm replaced — that delivered the same event and emitted the same
    /// pair. It pins the property against the OTHER regression available here, a
    /// raw `zones::` placement, which emits nothing at all and so fires no "put
    /// into a graveyard from anywhere" trigger. (The liminal seam's card-backed
    /// sibling was exactly such a raw placement; it no longer exists — a
    /// `ProposedEvent::TokenEntry` entrant is a CR 111.1 token by construction,
    /// so this path is the only place a CR 303.4g graveyard placement happens.)
    /// The revert-discriminating assertion for the routing change itself is in
    /// the redirect test below.
    #[test]
    fn the_stack_origin_graveyard_placement_emits_a_zone_changed() {
        let mut state = GameState::new_two_player(1);
        let id = card_aura(&mut state, P0, Zone::Stack);
        let mut events = Vec::new();

        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(id, Zone::Battlefield, id),
            &mut events,
        );

        assert!(matches!(result, ZoneMoveResult::Done));
        assert!(
            events.iter().any(|event| matches!(
                event,
                crate::types::events::GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Stack),
                    to: Zone::Graveyard,
                    ..
                } if *object_id == id
            )),
            "CR 400.7: the graveyard placement must be observable (got {events:?})"
        );
        assert!(
            !events.iter().any(|event| matches!(
                event,
                crate::types::events::GameEvent::ZoneChanged {
                    object_id,
                    to: Zone::Battlefield,
                    ..
                } if *object_id == id
            )),
            "CR 303.4g: nothing may observe the denied battlefield entry"
        );
    }

    /// CR 614.6 discriminating regression: the CR 303.4g graveyard placement is a
    /// FRESH event, so a board-wide `Moved` graveyard→exile redirect (Rest in
    /// Peace / Leyline of the Void) fires on it and the Aura ends in EXILE.
    ///
    /// The revert-failing assertion is `zone == Exile`. Rewriting the approved
    /// entry event's destination — the shape this replaced — skipped a second
    /// consult entirely, so the Aura landed in the graveyard with Rest in Peace on
    /// the battlefield. Structural twin of
    /// `engine_replacement::prevented_etb_graveyard_fallback_consults_moved_redirects`.
    #[test]
    fn the_stack_origin_graveyard_placement_consults_moved_redirects() {
        let mut state = GameState::new_two_player(1);
        // Rest in Peace-class redirect. Deliberately NOT a creature: a creature
        // would be a legal host for `enchant creature` and CR 303.4g would never
        // be reached.
        let rip = create_object(
            &mut state,
            CardId(90_400),
            P1,
            "Rest in Peace".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&rip)
            .expect("just created")
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .destination_zone(Zone::Graveyard)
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
                            enter_tapped: EtbTapState::Unspecified,
                            enters_attacking: false,
                            up_to: false,
                            enter_with_counters: vec![],
                            conditional_enter_with_counters: vec![],
                            face_down_profile: None,
                            enters_modified_if: None,
                        },
                    )),
            );

        let id = card_aura(&mut state, P0, Zone::Stack);
        let mut events = Vec::new();

        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(id, Zone::Battlefield, id),
            &mut events,
        );

        assert!(matches!(result, ZoneMoveResult::Done));
        assert_eq!(
            state.objects[&id].zone,
            Zone::Exile,
            "CR 614.6: the CR 303.4g graveyard placement is a fresh, replaceable \
             event — a graveyard→exile redirect must fire on it"
        );
        assert!(
            !state.players[0].graveyard.iter().any(|&gid| gid == id),
            "the Aura must not reach the graveyard with Rest in Peace out"
        );
        assert!(
            !state.battlefield.iter().any(|&bid| bid == id),
            "CR 303.4g: it still never enters the battlefield"
        );
    }

    /// Reach-guard for the redirect regression: with Rest in Peace out but a
    /// legal host present, the Aura enters normally. Without this, the exile
    /// assertion above could pass for the wrong reason (an entry blocked upstream
    /// and swept by some other rule).
    #[test]
    fn a_moved_redirect_does_not_disturb_a_hosted_entry() {
        let mut state = GameState::new_two_player(1);
        let rip = create_object(
            &mut state,
            CardId(90_400),
            P1,
            "Rest in Peace".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&rip)
            .expect("just created")
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .destination_zone(Zone::Graveyard)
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
                            enter_tapped: EtbTapState::Unspecified,
                            enters_attacking: false,
                            up_to: false,
                            enter_with_counters: vec![],
                            conditional_enter_with_counters: vec![],
                            face_down_profile: None,
                            enters_modified_if: None,
                        },
                    )),
            );
        let host = creature(&mut state, P0, "Host");
        let id = card_aura(&mut state, P0, Zone::Stack);
        let mut events = Vec::new();

        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(id, Zone::Battlefield, id),
            &mut events,
        );

        assert!(matches!(result, ZoneMoveResult::Done));
        assert_eq!(state.objects[&id].zone, Zone::Battlefield);
        assert_eq!(
            state.objects[&id].attached_to,
            Some(crate::game::game_object::AttachTarget::Object(host))
        );
    }

    /// CR 303.4c + CR 702.16c: a player who cannot legally be enchanted is not a
    /// legal host, so an Aura whose only candidate is that player takes the
    /// CR 303.4g arm rather than entering and being swept by CR 704.5m.
    ///
    /// Revert-failing assertion: `zone == Zone::Graveyard`. Without the
    /// `can_attach_to_player` filter the protected player counted as legal, the
    /// entry was allowed, and `attach_to_player` silently no-opped on the
    /// illegality.
    #[test]
    fn a_player_host_that_cannot_be_enchanted_is_not_a_legal_host() {
        let mut state = GameState::new_two_player(1);
        let id = card_aura_enchanting_players(&mut state, P0, Zone::Stack);
        // CR 702.16j: protection from everything on BOTH players, so no player is
        // a legal host and the enchant-player filter's population is empty.
        for player in [P0, P1] {
            state.add_transient_continuous_effect(
                id,
                P0,
                crate::types::ability::Duration::UntilEndOfTurn,
                TargetFilter::SpecificPlayer { id: player },
                vec![crate::types::ability::ContinuousModification::AddKeyword {
                    keyword: Keyword::Protection(
                        crate::types::keywords::ProtectionTarget::Everything,
                    ),
                }],
                None,
            );
        }

        let mut events = Vec::new();
        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(id, Zone::Battlefield, id),
            &mut events,
        );

        assert!(matches!(result, ZoneMoveResult::Done));
        assert_eq!(
            state.objects[&id].zone,
            Zone::Graveyard,
            "CR 303.4g: no legal player host, so the stack-origin Aura is put into \
             its owner's graveyard instead of entering"
        );
        assert!(!state.battlefield.iter().any(|&bid| bid == id));
    }

    /// Reach-guard twin of the test above: the same Aura with an unprotected
    /// player present enters and attaches to that player, so the negative there
    /// is not passing because enchant-player hosts are never offered at all.
    #[test]
    fn an_unprotected_player_is_still_a_legal_host() {
        let mut state = GameState::new_two_player(1);
        let id = card_aura_enchanting_players(&mut state, P0, Zone::Stack);
        state.add_transient_continuous_effect(
            id,
            P0,
            crate::types::ability::Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: P0 },
            vec![crate::types::ability::ContinuousModification::AddKeyword {
                keyword: Keyword::Protection(crate::types::keywords::ProtectionTarget::Everything),
            }],
            None,
        );

        let mut events = Vec::new();
        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(id, Zone::Battlefield, id),
            &mut events,
        );

        assert!(matches!(result, ZoneMoveResult::Done));
        assert_eq!(state.objects[&id].zone, Zone::Battlefield);
        assert_eq!(
            state.objects[&id].attached_to,
            Some(crate::game::game_object::AttachTarget::Player(P1)),
            "CR 303.4f: the sole legal player host is attached as the Aura enters"
        );
    }

    /// Reach-guard for the two pipeline tests above: the same move with a legal
    /// host on the battlefield DOES enter and attach, so their negatives are not
    /// passing because the entry was blocked somewhere upstream of CR 303.4f/g.
    #[test]
    fn a_hosted_card_aura_from_the_stack_enters_and_attaches() {
        let mut state = GameState::new_two_player(1);
        let host = creature(&mut state, P0, "Host");
        let id = card_aura(&mut state, P0, Zone::Stack);
        let mut events = Vec::new();

        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(id, Zone::Battlefield, id),
            &mut events,
        );

        assert!(matches!(result, ZoneMoveResult::Done));
        assert_eq!(state.objects[&id].zone, Zone::Battlefield);
        assert_eq!(
            state.objects[&id].attached_to,
            Some(crate::game::game_object::AttachTarget::Object(host)),
            "CR 303.4f: the sole legal host is attached as the Aura enters"
        );
    }

    /// The approved entry of the graveyard Aura `id` under P0's control,
    /// carrying the specified host `host` on the event (the shape a
    /// "put ... onto the battlefield attached to ..." effect produces), through
    /// the consult-and-deliver seam both zone movers share.
    fn deliver_specified_entry(
        state: &mut GameState,
        id: ObjectId,
        host: AttachTarget,
        events: &mut Vec<GameEvent>,
    ) -> AuraAwareZoneDelivery {
        let member = ObjectIncarnationRef::from_object(&state.objects[&id]);
        let mut event =
            ProposedEvent::zone_change(id, Zone::Graveyard, Zone::Battlefield, Some(id));
        if let ProposedEvent::ZoneChange {
            attach_to,
            controller_override,
            ..
        } = &mut event
        {
            *attach_to = Some(host);
            *controller_override = Some(P0);
        }
        deliver_replaced_zone_change_with_aura_host(
            state,
            id,
            member,
            event,
            Some(id),
            None,
            None,
            false,
            PausedEntryAttackSeat::DeliverySeat,
            None,
            None,
            events,
        )
    }

    /// Settles the board, then gives the graveyard Aura `id` an artifact type in
    /// its LIVE characteristics only: the residue an off-battlefield layer effect
    /// (Encroaching Mycosynth's "cards you own that aren't on the battlefield")
    /// leaves on the stored object until the next layer pass.
    fn add_off_battlefield_artifact_residue(state: &mut GameState, id: ObjectId) {
        crate::game::layers::mark_layers_full(state);
        crate::game::layers::flush_layers(state);
        state
            .objects
            .get_mut(&id)
            .expect("aura")
            .card_types
            .core_types
            .push(CoreType::Artifact);
    }

    /// CR 614.12 + CR 303.4i + CR 702.16c, object host: an entry that carries a
    /// specified host is attached on the entrant as it will exist on the
    /// battlefield, the view the consult admitted it on, not on the stored card
    /// that still carries its graveyard characteristics.
    ///
    /// Revert-failing assertion: `attached_to == Some(Object(host))`. With the
    /// delivery attach reading the stored, still-artifact card, the host's
    /// protection from artifacts refuses the attach (CR 701.3b).
    #[test]
    fn specified_object_host_attach_is_judged_on_the_entrant() {
        let mut state = GameState::new_two_player(1);
        let host = creature(&mut state, P0, "Protected Host");
        {
            let obj = state.objects.get_mut(&host).expect("host");
            obj.keywords
                .push(Keyword::Protection(ProtectionTarget::CardType(
                    "artifacts".to_string(),
                )));
            obj.base_keywords = obj.keywords.clone();
        }
        let id = card_aura(&mut state, P1, Zone::Graveyard);
        add_off_battlefield_artifact_residue(&mut state, id);
        assert!(
            state.objects[&id]
                .card_types
                .core_types
                .contains(&CoreType::Artifact),
            "reach-guard: before the move the stored card is an artifact"
        );

        let mut events = Vec::new();
        let result =
            deliver_specified_entry(&mut state, id, AttachTarget::Object(host), &mut events);

        assert!(matches!(
            result,
            AuraAwareZoneDelivery::Completed(ZoneMoveCompletion::Moved)
        ));
        assert_eq!(state.objects[&id].zone, Zone::Battlefield);
        assert_eq!(
            state.objects[&id].attached_to,
            Some(AttachTarget::Object(host)),
            "CR 614.12: the attach reads the entrant, which is not an artifact"
        );
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::Attached { attachment_id, target: TargetRef::Object(t) }
                if *attachment_id == id && *t == host
        )));

        // Paired negative: an Aura that IS an artifact on the battlefield has no
        // legal host here, so its entry does not happen (CR 303.4g).
        let mut state = GameState::new_two_player(1);
        let host = creature(&mut state, P0, "Protected Host");
        {
            let obj = state.objects.get_mut(&host).expect("host");
            obj.keywords
                .push(Keyword::Protection(ProtectionTarget::CardType(
                    "artifacts".to_string(),
                )));
            obj.base_keywords = obj.keywords.clone();
        }
        let id = card_aura(&mut state, P1, Zone::Graveyard);
        {
            let obj = state.objects.get_mut(&id).expect("aura");
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.base_card_types = obj.card_types.clone();
        }
        let mut events = Vec::new();
        let result =
            deliver_specified_entry(&mut state, id, AttachTarget::Object(host), &mut events);
        assert!(matches!(
            result,
            AuraAwareZoneDelivery::Completed(ZoneMoveCompletion::Remained)
        ));
        assert_eq!(state.objects[&id].zone, Zone::Graveyard);
        assert!(!events.iter().any(|e| matches!(
            e,
            GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. } if *object_id == id
        )));
    }

    /// CR 614.12 + CR 303.4i + CR 702.16c, player host: the same delivery seam
    /// as the object arm above, through `attach_to_player`'s own gate.
    ///
    /// Revert-failing assertion: `attached_to == Some(Player(P0))`. With the
    /// delivery attach reading the stored, still-artifact card, P0's protection
    /// from artifacts refuses the attach (CR 701.3b).
    #[test]
    fn specified_player_host_attach_is_judged_on_the_entrant() {
        let mut state = GameState::new_two_player(1);
        let id = card_aura_enchanting_players(&mut state, P1, Zone::Graveyard);
        state.add_transient_continuous_effect(
            id,
            P0,
            crate::types::ability::Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: P0 },
            vec![crate::types::ability::ContinuousModification::AddKeyword {
                keyword: Keyword::Protection(ProtectionTarget::CardType("artifacts".to_string())),
            }],
            None,
        );
        add_off_battlefield_artifact_residue(&mut state, id);
        assert!(
            state.objects[&id]
                .card_types
                .core_types
                .contains(&CoreType::Artifact),
            "reach-guard: before the move the stored card is an artifact"
        );

        let mut events = Vec::new();
        let result = deliver_specified_entry(&mut state, id, AttachTarget::Player(P0), &mut events);

        assert!(matches!(
            result,
            AuraAwareZoneDelivery::Completed(ZoneMoveCompletion::Moved)
        ));
        assert_eq!(state.objects[&id].zone, Zone::Battlefield);
        assert_eq!(
            state.objects[&id].attached_to,
            Some(AttachTarget::Player(P0)),
            "CR 614.12: the player gate reads the entrant, which is not an artifact"
        );
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::Attached { attachment_id, target: TargetRef::Player(p) }
                if *attachment_id == id && *p == P0
        )));
    }

    /// CR 702.5a + CR 701.3b: the projected delivery attach keeps the
    /// battlefield default of the stored gate. A delivery that reaches
    /// `deliver_replaced_batch_member` without the host consult (the
    /// replacement-choice resume) and carries a host that is no longer on the
    /// battlefield leaves the "Enchant creature" Aura (Pacifism's enchant)
    /// unattached, with no `GameEvent::Attached`, exactly as the `Stored` arm does.
    ///
    /// Revert-failing assertion: `attached_to == None`. Without the complete
    /// gate on the `Projected` arm, the graveyard creature card matches
    /// "creature" and the Aura is attached to it.
    #[test]
    fn projected_delivery_attach_refuses_an_off_battlefield_host() {
        let mut state = GameState::new_two_player(1);
        let host = create_object(
            &mut state,
            CardId(90_101),
            P0,
            "Graveyard Creature".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&host).expect("host");
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
        }
        let id = card_aura(&mut state, P1, Zone::Graveyard);
        let mut event =
            ProposedEvent::zone_change(id, Zone::Graveyard, Zone::Battlefield, Some(id));
        if let ProposedEvent::ZoneChange {
            attach_to,
            controller_override,
            ..
        } = &mut event
        {
            *attach_to = Some(AttachTarget::Object(host));
            *controller_override = Some(P0);
        }
        assert!(
            entry_attach_view(&state, &event).is_some(),
            "reach-guard: the delivery attach is judged on the Projected arm"
        );

        let mut events = Vec::new();
        let _ = deliver_replaced_batch_member(
            &mut state,
            event,
            Some(id),
            None,
            None,
            false,
            PostReplacementDrainOwner::DeliveryTail,
            PausedEntryAttackSeat::DeliverySeat,
            None,
            None,
            DeliveryAttachView::Unchecked,
            &mut events,
        );

        assert_eq!(
            state.objects[&id].zone,
            Zone::Battlefield,
            "reach-guard: the entry was delivered, so the attach block ran"
        );
        assert_eq!(
            state.objects[&id].attached_to, None,
            "CR 702.5a: a host off the battlefield is not a legal host"
        );
        assert!(!events.iter().any(|e| matches!(
            e,
            GameEvent::Attached { attachment_id, .. } if *attachment_id == id
        )));
    }

    /// A Serra's Emissary-shaped permanent: its controller has CR 702.16c
    /// protection from the card type it chose as it entered (CR 205.2).
    fn chosen_card_type_protection(
        state: &mut GameState,
        controller: PlayerId,
        chosen: CoreType,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(90_400),
            controller,
            format!("Emissary vs {chosen:?}"),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).expect("just created");
        obj.card_types.core_types.push(CoreType::Creature);
        obj.base_card_types = obj.card_types.clone();
        obj.chosen_attributes
            .push(ChosenAttribute::CardType(chosen));
        let protection = crate::types::ability::StaticDefinition::new(
            StaticMode::PlayerProtection(ProtectionTarget::ChosenCardType),
        )
        .affected(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::You),
        ));
        obj.static_definitions.push(protection.clone());
        obj.base_static_definitions = std::sync::Arc::new(vec![protection]);
        crate::game::layers::mark_layers_full(state);
        crate::game::layers::flush_layers(state);
        id
    }

    /// CR 303.4f + CR 701.3b + CR 303.4i on the PLAYER half of the act half: the
    /// attach must be judged against the entrant the decide half was given, not
    /// against the object stored under the Aura's id.
    ///
    /// `attach_to_player` carries its own CR 303.4i legality gate, so the object
    /// half's fix does not cover it. This is a SEAM test rather than a
    /// production-pipeline one, and deliberately so: `player_protection_from_object`
    /// is the only projection-sensitive input to that gate, and of the qualities it
    /// implements at the player level only `ChosenCardType` reads the attachment's
    /// characteristics — while every copy exception the parser produces moves the
    /// card-type set in the RESTRICTIVE direction. No production input can
    /// therefore reach this arm today; the fixture states the seam contract
    /// directly instead of inventing a card. See the note on
    /// `yenna_aura_token_copy::chosen_player_host_resume_survives_the_color_exception`.
    ///
    /// P1 is protected from artifacts, P0 from enchantments. The STORED body is an
    /// artifact enchantment (illegal for both); the ENTRANT is a plain enchantment
    /// (illegal for P0, legal for P1) — the shape a `SetCardTypes` copy exception
    /// yields. The revert-failing assertion is `attached_to == Some(Player(P1))`:
    /// with the act half reading the stored body, P1's protection from artifacts
    /// rejects the attach and CR 701.3b leaves the Aura unattached.
    #[test]
    fn player_host_attach_uses_the_supplied_entrant() {
        let mut state = GameState::new_two_player(1);
        chosen_card_type_protection(&mut state, P0, CoreType::Enchantment);
        chosen_card_type_protection(&mut state, P1, CoreType::Artifact);
        let id = card_aura_enchanting_players(&mut state, P0, Zone::Battlefield);
        {
            let obj = state.objects.get_mut(&id).expect("aura");
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.base_card_types = obj.card_types.clone();
        }
        // The CR 614.12 entrant: the same object without the artifact type.
        let mut entrant = state.objects[&id].clone();
        entrant
            .card_types
            .core_types
            .retain(|t| *t != CoreType::Artifact);
        entrant.base_card_types = entrant.card_types.clone();

        let hosts = entering_aura_hosts_projected(&state, id, &entrant, &[]);
        let EnteringAuraHosts::Hosts { legal_targets, .. } = &hosts else {
            panic!("an unattached Curse on the battlefield has a host verdict");
        };
        assert_eq!(
            legal_targets,
            &vec![TargetRef::Player(P1)],
            "reach-guard: judged against the ENTRANT, P1 is the sole legal player \
             host (P0 is protected from enchantments either way)"
        );

        let mut events = Vec::new();
        assert!(matches!(
            apply_entering_aura_hosts(&mut state, id, hosts, &mut events),
            EnteringAuraAttachment::Attached
        ));
        assert_eq!(
            state.objects[&id].attached_to,
            Some(crate::game::game_object::AttachTarget::Player(P1)),
            "CR 303.4i: the player gate must read the ENTRANT — the stored body's \
             artifact type is not the Aura that is entering"
        );
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::Attached {
                attachment_id,
                target: TargetRef::Player(p)
            } if *attachment_id == id && *p == P1
        )));
    }

    /// CR 303.4f: the multi-host pause parks the entrant, and only a real
    /// projection — never a `Stored` authority — is parked.
    ///
    /// Parking a snapshot for a seam whose stored object already IS the entrant
    /// would freeze characteristics the resume is better off reading live, and
    /// would change behaviour for the three pre-existing `ReturnAsAuraTarget`
    /// producers that share the resume arm.
    #[test]
    fn only_a_projected_entrant_is_parked_across_the_host_choice() {
        let mut state = GameState::new_two_player(1);
        creature(&mut state, P0, "Host A");
        creature(&mut state, P0, "Host B");
        let id = aura(&mut state, P0, enchant_creature());

        let stored_hosts = entering_aura_hosts(&state, id, &[]);
        assert!(matches!(
            apply_entering_aura_hosts(&mut state, id, stored_hosts, &mut Vec::new()),
            EnteringAuraAttachment::NeedsChoice { .. }
        ));
        assert!(
            state.entering_aura_authority.is_none(),
            "a `Stored` authority is never parked — the resume reads the object live"
        );

        let entrant = state.objects[&id].clone();
        let projected_hosts = entering_aura_hosts_projected(&state, id, &entrant, &[]);
        assert!(matches!(
            apply_entering_aura_hosts(&mut state, id, projected_hosts, &mut Vec::new()),
            EnteringAuraAttachment::NeedsChoice { .. }
        ));
        let parked = state
            .entering_aura_authority
            .as_ref()
            .expect("a projected entrant is parked for the resume");
        assert_eq!(parked.aura_id, id);

        // Spent by the resume, and honoured only for its own Aura.
        let other = aura(&mut state, P0, enchant_creature());
        let mut events = Vec::new();
        assert!(
            !attach_chosen_entering_aura_host(
                &mut state,
                other,
                &TargetRef::Object(id),
                &mut events
            ) || state.entering_aura_authority.is_none(),
            "a resume for a different Aura must not consume the parked entrant as its own"
        );
        assert!(
            state.entering_aura_authority.is_none(),
            "the parked authority never survives a `ReturnAsAuraTarget` resume"
        );
    }

    /// A token (an artifact, so never a host itself) whose static gives every
    /// creature protection from enchantments: the quality a co-entrant gives a host.
    fn protection_from_enchantments_token(state: &mut GameState) -> ObjectId {
        let id = create_object(
            state,
            CardId(90_500),
            P0,
            "Warding Token".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).expect("just created");
        obj.is_token = true;
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.base_card_types = obj.card_types.clone();
        let ward = crate::types::ability::StaticDefinition::new(StaticMode::Continuous)
            .affected(enchant_creature())
            .modifications(vec![
                crate::types::ability::ContinuousModification::AddKeyword {
                    keyword: Keyword::Protection(ProtectionTarget::CardType(
                        "enchantments".to_string(),
                    )),
                },
            ]);
        obj.static_definitions.push(ward.clone());
        obj.base_static_definitions = std::sync::Arc::new(vec![ward]);
        crate::game::layers::mark_layers_full(state);
        crate::game::layers::flush_layers(state);
        id
    }

    /// T12: CR 303.4f + CR 614.12, token batch. A token of the same batch that
    /// gives the host protection from enchantments did not exist when the Aura's
    /// host was judged: the sole host is attached, and a chosen host is attached
    /// at the resume (the judged board is rebuilt from the batch ledger). The
    /// control without the co-entrant judges on the live board: no host.
    /// Synthetic: nearest printed quality is Tattoo Ward's protection.
    #[test]
    fn a_token_aura_attaches_the_host_judged_before_its_batch() {
        // Sole host.
        let mut state = GameState::new_two_player(1);
        let host = creature(&mut state, P0, "Host");
        let ward = protection_from_enchantments_token(&mut state);
        let id = aura(&mut state, P0, enchant_creature());
        assert!(
            matches!(
                entering_aura_hosts(&state, id, &[]),
                EnteringAuraHosts::Hosts { ref legal_targets, .. } if legal_targets.is_empty()
            ),
            "control: on the live board the host's protection leaves no host"
        );
        let hosts = entering_aura_hosts(&state, id, &[ward]);
        let EnteringAuraHosts::Hosts {
            legal_targets,
            judged_on,
            ..
        } = &hosts
        else {
            panic!("an unattached Aura on the battlefield has a host verdict");
        };
        assert_eq!(legal_targets, &vec![TargetRef::Object(host)]);
        assert!(judged_on.is_some(), "judged on the board before the batch");
        assert!(matches!(
            apply_entering_aura_hosts(&mut state, id, hosts, &mut Vec::new()),
            EnteringAuraAttachment::Attached
        ));
        assert_eq!(
            state.objects[&id].attached_to,
            Some(AttachTarget::Object(host))
        );

        // Chosen host, attached at the resume.
        let mut state = GameState::new_two_player(1);
        let first = creature(&mut state, P0, "First");
        let second = creature(&mut state, P0, "Second");
        let ward = protection_from_enchantments_token(&mut state);
        let id = aura(&mut state, P0, enchant_creature());
        let hosts = entering_aura_hosts(&state, id, &[ward]);
        assert!(matches!(
            apply_entering_aura_hosts(&mut state, id, hosts, &mut Vec::new()),
            EnteringAuraAttachment::NeedsChoice { ref legal_targets, .. }
                if *legal_targets == vec![TargetRef::Object(first), TargetRef::Object(second)]
        ));
        assert!(
            state.entering_aura_authority.is_some(),
            "a host judged on another board parks the judged entrant"
        );
        // The pause writes the batch ledger the resume rebuilds the board from.
        state.last_created_token_ids = vec![ward];
        assert!(attach_chosen_entering_aura_host(
            &mut state,
            id,
            &TargetRef::Object(second),
            &mut Vec::new(),
        ));
        assert_eq!(
            state.objects[&id].attached_to,
            Some(AttachTarget::Object(second))
        );
    }

    /// A graveyard creature card, moved onto the battlefield by an effect, with
    /// the incarnation it had when the event announced it.
    fn delivered_member(state: &mut GameState, name: &str) -> (ObjectId, ObjectIncarnationRef) {
        let id = create_object(state, CardId(90_600), P0, name.to_string(), Zone::Graveyard);
        let obj = state.objects.get_mut(&id).expect("just created");
        obj.card_types.core_types.push(CoreType::Creature);
        obj.base_card_types = obj.card_types.clone();
        obj.power = Some(1);
        obj.toughness = Some(1);
        let announced = ObjectIncarnationRef::from_object(&state.objects[&id]);
        let mut events = Vec::new();
        let _ = move_object(
            state,
            ZoneMoveRequest::effect(id, Zone::Battlefield, id),
            &mut events,
        );
        assert_eq!(
            state.objects[&id].zone,
            Zone::Battlefield,
            "reach: delivered"
        );
        (id, announced)
    }

    /// T13: CR 303.4i + CR 614.12. An effect-specified host that entered earlier
    /// in the same event is not a legal host, so the Aura remains (CR 303.4g
    /// disposition); the same entry without co-entrants attaches to it.
    /// Synthetic: no printed card puts an Aura card onto the battlefield attached
    /// to an object entering in the same event (nearest printed: Nomad Mythmaker,
    /// with no co-entrants). Domesticated Mammoth enters with a Pacifism attached,
    /// but that Aura is a token, not this card move. The CR 303.4i check shares
    /// the CR 303.4f enumeration.
    #[test]
    fn a_specified_host_entering_in_the_same_event_is_refused() {
        for with_co_entrants in [true, false] {
            let mut state = GameState::new_two_player(1);
            let (co, announced) = delivered_member(&mut state, "Co-entrant");
            let id = card_aura(&mut state, P0, Zone::Graveyard);
            let member = ObjectIncarnationRef::from_object(&state.objects[&id]);
            let mut event =
                ProposedEvent::zone_change(id, Zone::Graveyard, Zone::Battlefield, Some(id));
            if let ProposedEvent::ZoneChange {
                attach_to,
                controller_override,
                co_entrants,
                ..
            } = &mut event
            {
                *attach_to = Some(AttachTarget::Object(co));
                *controller_override = Some(P0);
                if with_co_entrants {
                    *co_entrants = CoEntrants::for_entrant(&[announced, member], id);
                }
            }
            let result = deliver_replaced_zone_change_with_aura_host(
                &mut state,
                id,
                member,
                event,
                Some(id),
                None,
                None,
                false,
                PausedEntryAttackSeat::DeliverySeat,
                None,
                None,
                &mut Vec::new(),
            );
            if with_co_entrants {
                assert!(matches!(
                    result,
                    AuraAwareZoneDelivery::Completed(ZoneMoveCompletion::Remained)
                ));
                assert_eq!(state.objects[&id].zone, Zone::Graveyard);
            } else {
                assert_eq!(state.objects[&id].zone, Zone::Battlefield);
                assert_eq!(
                    state.objects[&id].attached_to,
                    Some(AttachTarget::Object(co))
                );
            }
        }
    }

    /// T14: CR 614.4 + CR 400.7. A member the event leaves on the battlefield as
    /// the incarnation it announced was there before the event and stays a host;
    /// a member that entered earlier in the event never is.
    #[test]
    fn an_announced_member_left_on_the_battlefield_stays_a_host() {
        let mut state = GameState::new_two_player(1);
        let resident = creature(&mut state, P0, "Resident");
        let resident_ref = ObjectIncarnationRef::from_object(&state.objects[&resident]);
        let (moved, moved_ref) = delivered_member(&mut state, "Moved");
        let id = card_aura(&mut state, P0, Zone::Graveyard);
        let aura_ref = ObjectIncarnationRef::from_object(&state.objects[&id]);
        let co_entrants = CoEntrants::for_entrant(&[resident_ref, moved_ref, aura_ref], id);

        let board = AuraHostBoard::for_entry(&state, id, co_entrants.as_deref());

        assert!(!board.never_hosts.contains(&resident));
        assert!(board.never_hosts.contains(&moved));
        assert!(
            board.into_judged_on().is_some(),
            "reach: an earlier member is moved off the judged board"
        );
    }

    /// T15: charter 1.4. A host prompt offered on the live board (no parked
    /// authority: the as-enters copy path, Second Harvest copying a token Copy
    /// Enchantment) keeps today's live attach at its resume even when the batch
    /// ledger lists a co-token, which a rebuilt pre-batch board would refuse. The
    /// copy path's own co-entrant exclusion is a follow-up; this preserves its
    /// behaviour until then.
    #[test]
    fn a_live_offered_host_prompt_resumes_with_the_live_attach() {
        let mut state = GameState::new_two_player(1);
        let co_token = creature(&mut state, P0, "Co-token");
        state.objects.get_mut(&co_token).expect("token").is_token = true;
        let id = aura(&mut state, P0, enchant_creature());
        state.last_created_token_ids = vec![co_token, id];
        assert!(state.entering_aura_authority.is_none());

        assert!(attach_chosen_entering_aura_host(
            &mut state,
            id,
            &TargetRef::Object(co_token),
            &mut Vec::new(),
        ));
        assert_eq!(
            state.objects[&id].attached_to,
            Some(AttachTarget::Object(co_token))
        );
    }
}

/// CR 708.3 + CR 708.2a: Turn an object face down as part of its battlefield
/// entry — snapshot the real face into `back_face`, then overwrite the live
/// characteristics with the face-down profile (the morph/manifest vanilla 2/2
/// plus any effect-specified extra types/subtypes) so the original is
/// restorable by `turn_face_up`. Mirrors `manifest_card`'s historical sequence.
///
/// Single authority shared by the normal delivery tail
/// (`deliver_replaced_zone_change`) and the replacement-choice resume arm
/// (`engine_replacement::handle_replacement_choice`). The resume arm previously
/// discarded the event's `face_down_profile`, so a face-down entry that parked
/// on a CR 616.1 ordering prompt (two external enter-tapped effects — Authority
/// of the Consuls + Imposing Sovereign class) resumed FACE UP, leaking the
/// morpher's hidden card.
pub(crate) fn apply_face_down_entry_profile(
    state: &mut GameState,
    object_id: ObjectId,
    profile: &FaceDownProfile,
) {
    if let Some(obj) = state.objects.get_mut(&object_id) {
        let original = crate::game::printed_cards::snapshot_object_face(obj);
        crate::game::morph::apply_face_down_creature_characteristics(obj, profile);
        // CR 708.2a: this object is now face down. `apply_face_down_creature_characteristics`
        // already raises the flag, but re-assert it here so the single authority is
        // self-sufficient: an Exile -> Battlefield entry runs `apply_zone_exit_cleanup`
        // *during* `move_to_zone`, which clears `face_down` on every exile exit
        // (CR 400.7, the foretold/exile reset). Without an explicit assertion the
        // restored face-down state would depend on a side effect of the characteristics
        // helper, so a future change to that helper could silently leak the entrant
        // face up. The early pre-flag in `deliver_replaced_zone_change` only has to
        // survive the entry guard (which runs before exit cleanup); this is the
        // authoritative final assertion that survives it.
        obj.face_down = true;
        // The public record of WHICH keyword action put this permanent face
        // down. Re-stamped on every face-down entry, and only meaningful while
        // `face_down` is true — the many turn-face-up paths leave it alone
        // rather than each having to remember to clear it.
        obj.face_down_cause = Some(profile.cause);
        obj.back_face = Some(original);
    }
}

/// CR 708.3 + CR 400.4a: the preflight of a face-down battlefield entry, before the move. The
/// object is turned face down before it enters, so the instant/sorcery entry guard inside
/// `zones::move_to_zone`, which reads only `face_down`, admits a face-down instant or sorcery
/// card (a manifested or cloaked spell card enters as a 2/2 creature, CR 701.40a / CR 701.58a),
/// and the origin-exit LKI and the zone-change record the move captures carry no printing.
/// Returns the prior `face_down` flag, so a rejected entry can roll back the flag (only the
/// flag); `None` when the object does not exist. The single authority shared by delivery and
/// the CR 614.12 projection (`filter::BattlefieldEntrantProjection`).
pub(crate) fn turn_face_down_before_battlefield_entry(
    state: &mut GameState,
    object_id: ObjectId,
) -> Option<bool> {
    let obj = state.objects.get_mut(&object_id)?;
    let prior_face_down = obj.face_down;
    obj.face_down = true;
    obj.conceal_printing();
    Some(prior_face_down)
}

/// CR 708.3 + CR 608.2c + CR 614.12a + CR 707.2: what a battlefield entry installs on the new
/// object right after the move, from what the entry event carries: the face-down profile
/// (turned face down before it enters) and, right after it, the chain-referent publish its
/// intent asks for, the as-enters choices made before it entered, and an enter-as-copy payload.
/// The single authority shared by delivery and the CR 614.12 projection
/// (`filter::BattlefieldEntrantProjection`).
pub(crate) fn install_battlefield_entry_characteristics(
    state: &mut GameState,
    object_id: ObjectId,
    face_down_profile: Option<&FaceDownProfile>,
    chain_referent: crate::types::zones::ChainReferentIntent,
    enter_with_choices: Option<&crate::types::proposed_event::EntryChoices>,
    enter_as_copy: Option<&crate::types::proposed_event::CopyTokenSpec>,
    events: &mut Vec<GameEvent>,
) {
    if let Some(profile) = face_down_profile {
        apply_face_down_entry_profile(state, object_id, profile);
    }
    // CR 608.2c: a permanent the instruction just produced is the
    // chain's most-recent created referent, so a following "it" / "that
    // creature" anaphor (`TargetFilter::LastCreated`) binds to it —
    // "manifest dread, then attach this Equipment to that creature"
    // (#7531).
    //
    // Keyed on the intent the REQUEST carried, not on any property of
    // the entrant: two effects can deliver an identical face-down
    // permanent and only one of them be the producer the sentence
    // refers back to. Published here rather than at the producing
    // effect so the synchronous arm, the manifest-dread continuation
    // and the CR 616.1 parked-entry resume all reach it — the intent
    // rides the parked event with the rest of the request — and only
    // once the entry has actually settled (the caller's `entered_battlefield`
    // gate), so a `CantEnterBattlefieldFrom` rejection publishes nothing.
    if chain_referent.publishes() {
        crate::game::morph::publish_face_down_entry_referent(state, object_id);
    }
    // CR 614.12a + CR 400.7: the entrant's as-enters choices were made
    // before it entered and rode the event; install them on the new object
    // (its `chosen_attributes` were reset as it entered) before ETB counters
    // and triggers observe it. CR 613.1: they can gate layer effects.
    if let Some(choices) = enter_with_choices {
        if let Some(object) = state.objects.get_mut(&object_id) {
            object.chosen_attributes.extend(choices.0.iter().cloned());
        }
        crate::game::layers::mark_layers_full(state);
    }
    // CR 614.12a + CR 616.1c + CR 707.2: An enter-as-copy replacement
    // selected its copy source before this delivery and carried those
    // copiable values on the proposed event. Install the copy effect before
    // ETB counters/triggers run so the permanent is observed as the copied
    // object as it enters, without overwriting its printed/base identity.
    if let Some(copy) = enter_as_copy {
        let payload = crate::game::effects::become_copy::PrecomputedCopyValues {
            source_id: copy.source_id,
            controller: copy.controller,
            // CR 400.7 + CR 611.2b: this effect applies to the
            // entering permanent, not to the copied object (which can
            // be absent by the time this replacement is delivered,
            // e.g. Mystic Reflection's resolved source).
            duration_subject: ObjectIncarnationRef::from_object(&state.objects[&object_id]),
            duration: copy.sacrifice_at.clone().unwrap_or(Duration::Permanent),
            values: (*copy.values).clone(),
            // The recipient keeps its own base (Clone is a 0/0
            // Shapeshifter underneath), so it rides the source's
            // captured descriptor — or the legacy live-field search
            // when the source had none — exactly like the exact refs.
            // Created copy-tokens never pass through here; their
            // descriptor is derived by the creation injectors.
            display: copy.display.clone(),
            additional_modifications: copy.additional_modifications.clone(),
            effect_kind: EffectKind::BecomeCopy,
        };
        let _ = crate::game::effects::become_copy::apply_precomputed_copy_values(
            state, object_id, payload, events,
        );
    }
}

/// CR 730.3e (second clause) + CR 730.2d + CR 614.6: compute the card-component
/// routing override for a merged permanent's leave.
///
/// `survivor_dest` is the merged permanent's already-consulted destination (the
/// survivor's post-replacement `to`). For a NON-token survivor every component
/// followed `survivor_dest` (clause 1, CR 730.3d) and this returns `None`. For a
/// TOKEN survivor (CR 730.2d: token iff the topmost component is a token), a
/// card-scoped (`NonToken`) `Moved` redirect did NOT match the survivor — so
/// `survivor_dest` is the pre-replacement default zone — but it DOES move the
/// merged permanent's CARD components. We discover where by running ONE
/// component-aware consult for a representative card component: a single
/// `replace_event` over a `ZoneChange { from: Battlefield, to: survivor_dest }`
/// proposal for that card. This is NOT a per-component re-consult — CR 616.1
/// ordering is resolved once for the card partition, never per card — and it
/// only READS the resolved destination (replacement does not move the object).
///
/// Returns `Some` only when the card consult diverges from `survivor_dest`
/// (i.e. a card-scoped redirect genuinely applies to cards but not the token
/// survivor); otherwise `None` (no override — the existing single-`to` routing
/// is already correct).
///
/// LIMITATION (homogeneous card partition): the representative-component consult
/// applies one card component's resolved destination to the ENTIRE card
/// partition. This is exact when every card component matches the card-scoped
/// redirect identically — true for the common case (RIP/Leyline "a card …"
/// matches every non-token) and for Mutate piles versus type-level filters (all
/// components are creatures). It can misroute only a heterogeneous partition
/// under a subtype/color-scoped card redirect (e.g. a green creature card merged
/// with a red creature card under a TOKEN survivor, versus "if a green creature
/// card would be put into a graveyard"): the off-filter card component would
/// follow the representative's redirect instead of its own default. Fully
/// correct per-component routing would evaluate each card component's filter
/// individually while resolving CR 616.1 ordering only once — deferred, because
/// per-component re-consults re-burn that ordering choice (the OQ#5
/// single-consult mandate) and the misroute requires a token-survivor Mutate
/// pile with mixed card characteristics under a scoped graveyard-redirect, which
/// no current card produces.
///
/// `// strict-failure: a one-shot ("the next time ... instead") leave redirect
/// would be consumed by this extra read-only consult; no such depletion-style
/// def is in the merged-leave class (the graveyard-redirect hosers are
/// continuous statics), so the double-stamp is benign.`
fn compute_merged_card_component_route(
    state: &mut GameState,
    survivor_id: ObjectId,
    survivor_dest: Zone,
    events: &mut Vec<GameEvent>,
) -> Option<MergedCardComponentRoute> {
    let survivor = state.objects.get(&survivor_id)?;
    // Clause 1 (CR 730.3d) already routed every component to `survivor_dest`
    // for a non-token survivor; only the token-survivor case needs the split.
    if !survivor.is_token || survivor.merged_components.is_empty() {
        return None;
    }
    // A representative CARD (non-token) component, excluding the survivor.
    let card_component = survivor
        .merged_components
        .iter()
        .copied()
        .find(|&id| id != survivor_id && state.objects.get(&id).is_some_and(|o| !o.is_token))?;

    // Single component-aware consult for the card partition. The card component
    // is still absorbed (on the battlefield via the survivor), so its leave
    // origin is the battlefield.
    let proposed = ProposedEvent::zone_change(
        card_component,
        Zone::Battlefield,
        survivor_dest,
        Some(survivor_id),
    );
    let card_dest = match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(ProposedEvent::ZoneChange { to, .. }) => to,
        // Prevented / NeedsChoice / non-ZoneChange: no usable redirect for the
        // card partition — fall back to the survivor's destination (no split).
        // strict-failure: a NeedsChoice here means the card partition matched an
        // Optional-mode def or a CR 616.1 ordering choice between multiple Moved
        // candidates; the fallback skips that genuine choice (rules-wrong for
        // the rare multi-candidate case) as the safe floor versus pausing
        // mid-delivery. `pipeline_loop` parks `pending_replacement` BEFORE
        // returning NeedsChoice — clear it, or the stranded record silently
        // truncates every SBA pass (sba.rs gates on `pending_replacement`) for
        // the rest of the game and serializes as garbage into saves.
        _ => {
            state.pending_replacement = None;
            return None;
        }
    };

    (card_dest != survivor_dest).then_some(MergedCardComponentRoute {
        default_dest: survivor_dest,
        card_dest,
    })
}

/// The player who owns `object_id` once it enters `to`, when that differs from
/// its current owner.
///
/// Under `EntryOwnership::ActorOwns` the ownership actor
/// (`MoveActors::ownership_actor`; an event saved before that input existed
/// supplies its one recorded player) becomes the owner of a card it takes
/// into hand out of a container both seats read as one (CR 400.3
/// otherwise routes it to its owner's hand), of a spell it casts (CR 601.2a),
/// and of a land it plays (CR 305.1). A Battlefield entry rebinds only when the
/// event has no source object: effect moves (Reanimate, blink) carry one and
/// keep the owner, the land-play special action (CR 116.1) carries none.
fn entry_receiver(
    state: &GameState,
    object_id: ObjectId,
    to: Zone,
    ownership_actor: Option<PlayerId>,
    cause: Option<ObjectId>,
) -> Option<PlayerId> {
    let actor = ownership_actor?;
    match state.format_config.format.entry_ownership() {
        EntryOwnership::OwnerKept => return None,
        EntryOwnership::ActorOwns => {}
    }
    let object = state.objects.get(&object_id)?;
    let rebinds = match to {
        Zone::Hand => state.object_in_players_zone(object, object.zone, actor),
        Zone::Stack => true,
        Zone::Battlefield => cause.is_none(),
        Zone::Library | Zone::Graveyard | Zone::Exile | Zone::Command => false,
    };
    (rebinds && object.owner != actor).then_some(actor)
}

/// Deliver a zone-change event that has already passed through replacement.
///
/// The event's `library_placement` (CR 701.24a): when its delivered destination is
/// the library AND a specific position was requested, the object is placed at
/// that index and the library is NOT shuffled — a placement instruction is not a
/// shuffle instruction (CR 701.24a defines shuffling). `None` = the zone-default
/// placement, which the tail's auto-shuffle convention then randomizes. A
/// `Moved` replacement may have redirected the event to a non-library zone; the
/// placement then has no effect (the index/shuffle gates both key on
/// `to == Zone::Library`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn deliver_replaced_zone_change(
    state: &mut GameState,
    event: ProposedEvent,
    source_id: Option<ObjectId>,
    duration: Option<&Duration>,
    exile_controller: Option<PlayerId>,
    track_exiled_by_source: bool,
    drain: PostReplacementDrainOwner,
    events: &mut Vec<GameEvent>,
) -> ZoneDeliveryResult {
    debug_assert!(
        !matches!(
            &event,
            ProposedEvent::ZoneChange {
                to: Zone::Battlefield,
                enters_attacking: true,
                ..
            }
        ) || !matches!(drain, PostReplacementDrainOwner::DeliveryTail),
        "an attacking entry whose chain drains in its tail names its seat's authority"
    );
    deliver_replaced_batch_member(
        state,
        event,
        source_id,
        duration,
        exile_controller,
        track_exiled_by_source,
        drain,
        PausedEntryAttackSeat::DeliverySeat,
        None,
        None,
        DeliveryAttachView::Unchecked,
        events,
    )
}

#[allow(clippy::too_many_arguments)]
fn deliver_replaced_batch_member(
    state: &mut GameState,
    event: ProposedEvent,
    source_id: Option<ObjectId>,
    duration: Option<&Duration>,
    exile_controller: Option<PlayerId>,
    track_exiled_by_source: bool,
    drain: PostReplacementDrainOwner,
    attack_seat: PausedEntryAttackSeat,
    // Exact insertion index for a grouped fixed-position library member.
    explicit_library_index: Option<usize>,
    owner: Option<MemberDeliveryOwner>,
    attach_view: DeliveryAttachView,
    events: &mut Vec<GameEvent>,
) -> ZoneDeliveryResult {
    // A merged permanent's departure is the only path that consumes the
    // component-delivery parent, so ordinary batch members never clone the
    // proposed event for it.
    let merged_permanent_leave = matches!(
        &event,
        ProposedEvent::ZoneChange { object_id, from, merged_departure: None, .. }
            if *from == Zone::Battlefield
                && state
                    .objects
                    .get(object_id)
                    .is_some_and(|object| !object.merged_components.is_empty())
    );
    let component_parent =
        owner
            .filter(|_| merged_permanent_leave)
            .map(|owner| PendingComponentDeliveryParent {
                parent_group_id: owner.group,
                member: owner.member,
                expected_event: owner.expected_event.unwrap_or_else(|| event.clone()),
                inherited_arrangements: owner.inherited_arrangements,
            });
    // CR 614.12: the entrant view the attach is judged on, read before the
    // move: the host check's own view when one ran, else read here.
    let attach_view = match attach_view {
        DeliveryAttachView::Unchecked => entry_attach_view(state, &event).map(|entrant| {
            Box::new(JudgedAura {
                entrant: *entrant,
                judged_on: None,
            })
        }),
        DeliveryAttachView::HostChecked(view) => view,
    };
    if let ProposedEvent::ZoneChange {
        object_id,
        from,
        to,
        library_placement,
        cause,
        attach_to,
        enter_transformed: should_transform,
        enter_tapped: should_tap,
        enters_attacking,
        enter_with_counters,
        enter_with_grants,
        controller_override: ctrl_override,
        face_down_profile,
        face_down_in_exile,
        chain_referent,
        enter_as_copy,
        enter_with_choices,
        discard_frame,
        performed_by,
        ownership_actor,
        library_shuffle,
        applied,
        with_entry_effect,
        co_entrants,
        merged_departure,
        ..
    } = event
    {
        if state
            .objects
            .get(&object_id)
            .is_some_and(|object| entry_controller_has_left(state, object, to, ctrl_override))
        {
            return ZoneDeliveryResult::Done;
        }
        // CR 614.12a + CR 603.6d: the slice this delivery appends, whose entry a
        // pause before the as-enters continuation holds.
        let delivery_start = events.len();
        // CR 611.2e + CR 614.12: the own-abilities view of the carried with-entry effect.
        let entrant_abilities = EntrantAbilities::of(with_entry_effect.as_deref());
        if let Some(entry) = state.liminal_entries.get_mut(&object_id) {
            entry.replacement_applied = applied.clone();
        }
        let exile_tracking = if track_exiled_by_source {
            ZoneDeliveryExileTracking::TrackBySource
        } else {
            ZoneDeliveryExileTracking::None
        };
        // CR 701.9a + CR 400.7: Capture the card while it is still in hand.
        // The discard frame, not a current-zone lookup, owns the eventual
        // contingent condition's facts through redirects and replacement pauses.
        let discard_lki = discard_frame.and_then(|_| {
            (from == Zone::Hand)
                .then(|| {
                    state
                        .objects
                        .get(&object_id)
                        .map(|object| object.snapshot_for_mana_spent())
                })
                .flatten()
        });

        if merged_permanent_leave {
            // CR 730.3d + CR 903.9c: the merged permanent's already-approved
            // event is expanded into a single pausable batch. Each component
            // inherits `applied`, so a replacement that affected the merged
            // event is not consulted again; the batch nevertheless consults
            // component-specific replacements, including CR 903.9b.
            state.merged_card_component_route = None;
            return match crate::game::merge::move_merged_permanent_for_parent(
                state,
                object_id,
                to,
                library_placement.as_deref(),
                library_shuffle,
                &applied,
                performed_by,
                component_parent,
                events,
            ) {
                BatchMoveResult::Done => apply_zone_delivery_tail(
                    state,
                    object_id,
                    from,
                    to,
                    cause,
                    source_id,
                    duration,
                    exile_controller,
                    exile_tracking,
                    drain,
                    library_placement.as_deref(),
                    events,
                ),
                BatchMoveResult::NeedsChoice => replacement_pause_delivery_result(state),
            };
        }

        let split_component_survivor = state.objects.get(&object_id).and_then(|object| {
            (from == Zone::Battlefield
                && object.zone == Zone::Battlefield
                && !state.battlefield.contains(&object_id))
            .then(|| {
                merged_departure
                    .map(|departure| {
                        ObjectIncarnationRef::of(departure.object_id, departure.incarnation + 1)
                    })
                    .or(object.split_from_merge_survivor)
            })
            .flatten()
        });

        // CR 614.1d + CR 614.4: a static that modifies how objects enter is a replacement
        // effect, and it must already exist before the event. Snapshot the definitions before
        // `move_to_zone`, so a newly-entered permanent cannot retroactively supply its own,
        // and skip a member delivered earlier in this same event (Deanna Troi returned with the
        // entrant by one Ever After).
        let enters_with_additional_counter_statics: Vec<_> = if to == Zone::Battlefield {
            crate::game::functioning_abilities::game_active_statics(state)
                .filter(|(source_obj, def)| {
                    matches!(
                        def.mode,
                        crate::types::statics::StaticMode::EntersWithAdditionalCounters { .. }
                    ) && !co_entrants
                        .as_deref()
                        .is_some_and(|co_entrants| co_entrants.entered_earlier(source_obj))
                })
                .map(|(source_obj, def)| (source_obj.id, def.clone()))
                .collect()
        } else {
            Vec::new()
        };

        // CR 614.12a + CR 614.13a: snapshot the pre-entry eligible pool the instant
        // before the FIRST co-entering devourer enters; persisted (is_none gate) so all
        // co-entering devourers share it. Excludes self + every co-arriver.
        if to == Zone::Battlefield
            && state.active_devour_eligible_snapshot().is_none()
            && crate::game::engine_replacement::object_has_devour_replacement(state, object_id)
        {
            state.push_devour_change_zone_snapshot(state.battlefield.iter().copied().collect());
        }

        // CR 400.7d + CR 608.3: a permanent spell's resolution turns the spell
        // into the permanent, and an ability of that permanent may reference
        // information about the spell that became it — including what costs
        // were paid (kicker, additional costs, convoke) and how it was cast.
        // `reset_for_battlefield_entry` (CR 400.7) clears that cast-link family
        // on entry, so snapshot it from the pre-move STACK object and restore
        // it right after the move. Gated on `from == Stack`: establishment is
        // exclusive to the cast pathway (`finalize_cast_to_stack` stamps the
        // stack object), and an effect-driven put (Reanimate class) must NOT
        // resurrect stale cast provenance — its entry is a new object with no
        // cast linkage (CR 400.7, no exception applies).
        let cast_link = (from == Zone::Stack && to == Zone::Battlefield)
            .then(|| {
                state.objects.get(&object_id).map(|obj| CastLinkSnapshot {
                    cast_from_zone: obj.cast_from_zone,
                    cast_controller: obj.cast_controller,
                    cast_timing_permission: obj.cast_timing_permission.map(|(p, _)| p),
                    kickers_paid: obj.kickers_paid.clone(),
                    gift_recipient: obj.gift_recipient,
                    additional_cost_payment_count: obj.additional_cost_payment_count,
                    additional_cost_payments: obj.additional_cost_payments.clone(),
                    convoked_creatures: obj.convoked_creatures.clone(),
                    cast_cost_paid_object: obj.cast_cost_paid_object.clone(),
                })
            })
            .flatten();

        // CR 730.3e (second clause): if a TOKEN merged permanent leaves the
        // battlefield while a card-scoped (`NonToken`) `Moved` redirect is
        // active, the redirect did NOT match the token survivor (so `to` above
        // is the pre-replacement default zone for the survivor + its token
        // components), but it DOES move the merged permanent's CARD components.
        // Run ONE additional component-aware consult here (NOT per component —
        // a single `replace_event` for the card-component partition, so CR 616.1
        // ordering is computed once for the partition, not re-burned per card),
        // and stash the resulting `card_dest` so the survivor split routes card
        // components there while the token survivor + token components take the
        // default zone. A no-op (no route stashed) for non-token survivors
        // (clause 1, already handled — every component followed the survivor's
        // redirected `to`) and when no card-scoped redirect diverges.
        state.merged_card_component_route = if merged_departure.is_none() {
            compute_merged_card_component_route(state, object_id, to, events)
        } else {
            None
        };

        // CR 701.24a: deliver to a specific library index when the event's
        // destination is the library and a position was requested (a placement is
        // not a shuffle); otherwise the zone-default `move_to_zone` (which the
        // tail then auto-shuffles per CR 701.24a — shuffling = randomizing so no
        // player knows the order). `move_to_library_at_index` performs the same full
        // cross-zone cleanup (LKI, transform revert, layer pruning) as
        // `move_to_zone` — it differs only in placing at an index instead of
        // shuffling. A `Moved` redirect may have changed `to` away from Library,
        // in which case the placement is inert and the default mover runs.
        // CR 708.2a + CR 304.4 / CR 400.4a: A card put onto the battlefield face
        // down enters as a 2/2 creature, so the instant/sorcery battlefield-entry
        // guard in `move_to_zone` must not reject it. The full face-down profile
        // is applied just after the move (below), but that guard runs *inside*
        // `move_to_zone` and only reads `face_down` — which is still false there.
        // Flag the object face down up front so a non-permanent (instant/sorcery)
        // manifest/morph entry isn't bounced back to its origin zone. A
        // Library/Hand -> Battlefield manifest never hits the face_down-clearing
        // reset branches (those key on `from` == Exile/Battlefield/Stack), so the
        // flag survives until the profile is applied.
        // Snapshot the pre-move `face_down` so the preflight flag set below can be
        // rolled back if the battlefield entry is ultimately rejected: a
        // `CantEnterBattlefieldFrom` static such as Grafdigger's Cage makes
        // `move_to_zone` early-return WITHOUT moving the object (CR 614.1d), and a
        // blocked manifest/morph entry must not strand the card face down in its
        // origin zone.
        let face_down_preflight = to == Zone::Battlefield && face_down_profile.is_some();
        let prior_face_down = if face_down_preflight {
            turn_face_down_before_battlefield_entry(state, object_id)
        } else {
            None
        };
        // pod-lab loop-3 Q5: tracks whether this delivery took the plain,
        // non-merge, non-library-placement `move_to_zone` branch — the ONLY
        // branch whose own internal dirty-mark decision (see the carve-out
        // added to `move_to_zone` above) is trustworthy enough to let the
        // redundant check below skip re-marking `Full`. `false` for both the
        // library-placement branch and the merge-survivor branch, neither of
        // which is analyzed by that carve-out.
        let took_plain_zone_transfer;
        match (split_component_survivor, to, library_placement.as_ref()) {
            (Some(survivor_successor), _, position) => {
                // CR 730.3 + CR 730.3c: an absorbed component arrives without
                // independently leaving the battlefield; retain its successor
                // link and sole incarnation bump in the existing component mover.
                took_plain_zone_transfer = false;
                crate::game::merge::put_component_into_zone(
                    state,
                    object_id,
                    to,
                    Some(survivor_successor),
                    events,
                );
                if let (Zone::Library, Some(position)) = (to, position) {
                    let owner = state.objects[&object_id].owner;
                    let index = explicit_library_index.or_else(|| library_position_index(position));
                    zones::reorder_within_library(state, owner, &[object_id], index);
                }
            }
            (None, Zone::Library, Some(position)) => {
                took_plain_zone_transfer = false;
                let index = explicit_library_index.or_else(|| library_position_index(position));
                zones::move_to_library_at_index(state, object_id, index, events);
            }
            (None, _, _) => {
                took_plain_zone_transfer = true;
                // CR 712.14a: carry the effect-driven "enters transformed"
                // intent into the battlefield-entry guard so a non-permanent
                // FRONT face (e.g. instant/sorcery) may enter as its PERMANENT
                // back face. `should_transform` is destructured from
                // `ProposedEvent::ZoneChange.enter_transformed` above; the
                // flag is inert for any non-battlefield destination (the guard
                // gates on `to == Battlefield`).
                // CR 614.6: the recorded ownership input decides ownership,
                // so a move redirected to another zone keeps the input it
                // was requested with; its performer never stands in for
                // it. Only an event saved before the input existed, which
                // recorded one player for both roles, reads `performed_by`.
                let receiver = entry_receiver(
                    state,
                    object_id,
                    to,
                    ownership_actor.resolve(performed_by),
                    cause,
                );
                zones::move_to_zone_with_entry_flags(
                    state,
                    object_id,
                    to,
                    events,
                    should_transform,
                    receiver,
                    merged_departure,
                );
            }
        }
        if face_down_in_exile.is_face_down() && to == Zone::Exile {
            zones::mark_face_down_in_exile(state, events, object_id);
            crate::game::exile_links::link_search_look(state, object_id, source_id);
        }
        // CR 730.3e: the survivor split (inside `move_to_zone` above) has consumed
        // any clause-2 routing override; clear it so it never leaks into a later
        // unrelated move. Purely synchronous lifetime (set → consumed → cleared in
        // this one delivery), so it never crosses a pause.
        state.merged_card_component_route = None;
        // CR 406.6 + CR 400.8 + CR 608.2c: an object that settles in exile —
        // including one exiled again from exile, which becomes a new object
        // that has just been exiled — records the player who performed this
        // move as the player who exiled it. `move_to_zone` cleared any prior
        // record on the way out (CR 400.7), so only this delivery's performer
        // survives.
        if to == Zone::Exile {
            if let Some(player) = performed_by {
                crate::game::exile_links::record_exiling_player(state, object_id, player);
            }
        }
        // CR 614.17d: determine whether the object actually entered the battlefield.
        // `move_to_zone` rejects a battlefield entry without moving the object when
        // a `CantEnterBattlefieldFrom` static (e.g. Grafdigger's Cage) matches, so
        // a `to == Battlefield` request can leave the object in its origin zone.
        let entered_battlefield = to == Zone::Battlefield
            && state
                .objects
                .get(&object_id)
                .is_some_and(|obj| obj.zone == Zone::Battlefield);
        // CR 701.9a + CR 614.1: The inner move has now completed with its
        // final replacement-selected destination. Append one operation-owned
        // result exactly once; a prevented move never reaches this delivery.
        if let (Some(frame_id), Some(lki), Some(final_zone)) = (
            discard_frame,
            discard_lki,
            state.objects.get(&object_id).map(|object| object.zone),
        ) {
            if final_zone != Zone::Hand {
                let (recorded, source_id) = {
                    let frame = state
                        .resolution_stack
                        .active_discard_or_direct_continuation_parent_mut(frame_id)
                        .expect("discard provenance must name the active discard operation");
                    let recorded = frame.results.is_empty();
                    let source_id = frame.source_id;
                    if recorded {
                        frame
                            .results
                            .push(crate::types::ability::DiscardedCardResult {
                                object_id,
                                lki: lki.clone(),
                                final_zone,
                            });
                    }
                    (recorded, source_id)
                };
                if recorded {
                    crate::game::restrictions::record_discard(state, lki.owner);
                    if final_zone == Zone::Graveyard {
                        crate::game::restrictions::record_card_discarded(state, object_id);
                    }
                    events.push(GameEvent::Discarded {
                        player_id: lki.owner,
                        object_id,
                        source_id,
                    });
                }
            }
        }
        // Roll back the face-down preflight flag when the entry was rejected, so a
        // blocked manifest/morph leaves the card unchanged in its origin zone
        // rather than stranded face down (corrupting hidden state for a move that
        // never happened). On a successful entry the flag is re-asserted by
        // `apply_face_down_entry_profile` below, so this restore is inert.
        if face_down_preflight && !entered_battlefield {
            if let (Some(prior), Some(obj)) = (prior_face_down, state.objects.get_mut(&object_id)) {
                obj.face_down = prior;
            }
        }
        // CR 400.7d: restore the cast link immediately after the entry reset —
        // BEFORE the face-down / counter blocks, so a counter-replacement pause
        // (CR 616.1) cannot strand the resumed permanent without its kicker /
        // convoke / cast-timing memory (the pre-pipeline stack.rs epilogue ran
        // after the counter blocks and was skipped by their early returns).
        if let Some(link) = cast_link {
            if let Some(obj) = state.objects.get_mut(&object_id) {
                obj.cast_from_zone = link.cast_from_zone;
                obj.cast_controller = link.cast_controller;
                // CR 603.4: trigger conditions compare the stamp against the
                // CURRENT turn (`triggers.rs` reads `(permission, turn)`), so
                // re-stamp with the resolution turn — mirroring the
                // `apply_pending_spell_resolution` restore. Cast turn and
                // resolution turn are always equal (the stack empties before a
                // turn ends), so this also preserves the captured value.
                if let Some(permission) = link.cast_timing_permission {
                    obj.cast_timing_permission = Some((permission, state.turn_number));
                }
                obj.kickers_paid = link.kickers_paid;
                obj.gift_recipient = link.gift_recipient;
                obj.additional_cost_payment_count = link.additional_cost_payment_count;
                obj.additional_cost_payments = link.additional_cost_payments;
                obj.convoked_creatures = link.convoked_creatures;
                obj.cast_cost_paid_object = link.cast_cost_paid_object;
            }
        }
        // CR 707.10f + CR 608.3f: The is_copy→is_token flip for a resolving
        // permanent-spell copy now happens UPSTREAM in `stack.rs::resolve_top`,
        // at the top of the `dest == Zone::Battlefield` block — BEFORE the
        // ProposedEvent is built, before `replace_event` matches the ZoneChange,
        // and before the zone-change record snapshots is_token. That is the sole
        // path a copy (only ever created on the stack by `Effect::CastCopyOfCard`)
        // reaches the battlefield, so no un-flipped copy can arrive here.
        // pod-lab loop-3 Q5: `move_to_zone` (above) already made the correct,
        // precise dirty-mark decision for a plain transfer that actually
        // landed on the battlefield — this check no longer re-clobbers it to
        // `Full`. Gated on `entered_battlefield && took_plain_zone_transfer`
        // together, not `took_plain_zone_transfer` alone: a rejected entry
        // (Grafdigger's Cage-class `CantEnterBattlefieldFrom`, CR 614.1d) has
        // `entered_battlefield == false` and must keep this unconditional
        // mark, since `move_to_zone` never reached its own mark block for a
        // rejected entry at all. A merge-survivor delivery or a
        // library-placement delivery is `took_plain_zone_transfer == false`
        // and is untouched, exactly as before.
        if from == Zone::Battlefield
            || (to == Zone::Battlefield && !(entered_battlefield && took_plain_zone_transfer))
        {
            crate::game::layers::mark_layers_full(state);
        }
        // CR 708.3: An object put onto the battlefield face down is turned face
        // down BEFORE it enters, so its ETB abilities don't trigger and its
        // characteristics are the face-down profile (CR 708.2a), not the real
        // card's. Done before the controller-override and ETB-counter/trigger
        // blocks below so triggers (if any later applied) see the face-down
        // state. Shared single authority with the replacement-choice resume arm
        // (`engine_replacement::handle_replacement_choice`), so a paused
        // face-down entry cannot resume face-up.
        //
        // Gated on `entered_battlefield` (not merely `to == Battlefield`): if a
        // `CantEnterBattlefieldFrom` static rejected the entry, the object is still
        // in its origin zone, and applying the face-down profile there would morph
        // a card that never moved (CR 614.1d). Combined with the preflight rollback
        // above, a blocked manifest/morph leaves the card fully unchanged.
        //
        // The face-down profile, the chain-referent publish, the as-enters choices and an
        // enter-as-copy payload are installed by the single authority shared with the CR 614.12
        // projection (`filter::BattlefieldEntrantProjection`).
        if entered_battlefield {
            install_battlefield_entry_characteristics(
                state,
                object_id,
                face_down_profile.as_deref(),
                chain_referent,
                enter_with_choices.as_deref(),
                enter_as_copy.as_deref(),
                events,
            );
            // The face-down profile (morph/manifest/disguise/cloak) may have changed
            // the object's characteristics (e.g., a manifested land becomes a creature).
            // Update the battlefield entry record to reflect the entry-time state.
            crate::game::restrictions::update_battlefield_entry_record_for_object(state, object_id);
        }
        // CR 614.1c + CR 611.2a + CR 616.1: install every "and with …" entry
        // grant the applied replacements folded onto this event, in
        // application order — the post-entry drain holds a single ready
        // continuation, so resolving them here (through the same chain
        // authority the drain uses) is what preserves the second and later
        // same-entry riders. Gated on a battlefield arrival like the counters
        // below; a redirected entry drops its grants with them.
        if entered_battlefield {
            let grants = EnterWithGrants::of(&enter_with_grants);
            for grant in grants {
                // The source-as-SelfRef hook, mirroring the drain's Template
                // dispatch: the grant binds the entering object.
                let resolved = crate::game::ability_utils::build_resolved_from_def_with_targets(
                    &grant.grant,
                    object_id,
                    grant.controller,
                    vec![TargetRef::Object(object_id)],
                );
                // Entry-grant links are prompt-free by construction (pure
                // static registration — `effects::effect` performs no
                // `waiting_for` write), so a prompt here is unreachable; the
                // resolver reports one rather than installing it, keeping the
                // invariant explicit.
                let prompt = crate::game::engine_replacement::resolve_post_replacement_chain(
                    state, &resolved, events,
                );
                if prompt.is_some() {
                    debug_assert!(false, "entry-grant install must not prompt: {prompt:?}");
                }
            }
            if !grants.is_empty() {
                crate::game::layers::mark_layers_full(state);
            }
        }
        // CR 712.14a: A permanent put onto the battlefield transformed enters back face up.
        if should_transform && to == Zone::Battlefield {
            if let Some(obj) = state.objects.get(&object_id) {
                if obj.back_face.is_some() && !obj.transformed {
                    let _ = crate::game::transform::enter_back_face_up(state, object_id);
                }
            }
        }
        // CR 614.1: Apply enter-tapped if the effect or replacement set it.
        // CR 701.26a: Only an untapped permanent can be tapped, so route the
        // entry tap through the single object-status authority — it captures
        // the exact incarnation and prior state as a resolved command instead
        // of writing `tapped` raw. The existence guard preserves the prior
        // silent skip when the object is no longer present.
        if should_tap.resolve(false)
            && to == Zone::Battlefield
            && state.objects.contains_key(&object_id)
        {
            crate::game::object_state::resolve_and_apply_object_edit(
                state,
                object_id,
                crate::types::resolved_commands::ResolvedObjectStatus::Tapped,
                true,
            )
            .expect("an entering permanent must satisfy the resolved tap precondition");
        }
        // CR 603.6a + CR 400.7: Record which ability placed this permanent so
        // anti-recursion intervening-ifs ("if it wasn't put onto the battlefield
        // with this ability") can exclude permanents this very ability placed.
        // `move_to_zone` already ran `reset_for_battlefield_entry` (clearing the
        // field to None); set it only for ability-effect-driven entries. This is
        // synchronous and lands before `process_triggers`, so the field is
        // visible at ETB trigger fire-time (CR 603.4).
        if to == Zone::Battlefield {
            if let Some(src) = source_id {
                // CR 733: route the stamp through its single authority so the
                // provenance is captured as a resolved command instead of written
                // raw. The authority keeps the prior silent skip when the object
                // is no longer present.
                zones::stamp_battlefield_entry_provenance(state, object_id, src);
            }
        }
        // CR 110.2a: Apply controller override if the effect specifies
        // "under your control" — set before triggers fire.
        if let Some(new_controller) = ctrl_override {
            if to == Zone::Battlefield {
                zones::apply_battlefield_entry_controller_override(
                    state,
                    events,
                    object_id,
                    new_controller,
                );
            }
        }
        // CR 303.4 + CR 701.3a: A non-spell Aura entry carries its host through
        // the ZoneChange event, whether the effect specified it or a player
        // chose it under CR 303.4f. CR 614.17d: gated on
        // `entered_battlefield` (the delivered entry), not the intended
        // destination: when a "can't enter the battlefield" static refused the
        // entry the Aura never entered, so nothing attaches and no
        // `GameEvent::Attached` reaches attachment observers.
        if entered_battlefield {
            if let Some(target) = attach_to {
                // CR 303.4f + CR 614.12: judged on the projected entrant. A
                // host-checked entry reuses the check's view and, when a
                // co-entrant had already entered, gates the attach on the board
                // the host was judged on, so a quality a co-entrant gives the
                // Aura or the host does not veto it; CR 704.5m then judges the
                // attachment on the live board. An entry with no host check (a
                // resolving Aura spell, CR 608.3c, or another delivery outside
                // the consult) is projected here.
                let authority = attach_view.as_deref().map_or(
                    crate::game::effects::attach::AttachmentAuthority::Stored,
                    |judged| {
                        crate::game::effects::attach::AttachmentAuthority::Projected(
                            &judged.entrant,
                        )
                    },
                );
                match attach_view
                    .as_deref()
                    .and_then(|judged| judged.judged_on.as_deref())
                {
                    Some(judged_on) => {
                        crate::game::effects::attach::attach_entering_aura_judged_on(
                            state,
                            judged_on,
                            object_id,
                            &crate::game::effects::attach::target_ref_from_attach_target(target),
                            authority,
                            events,
                        );
                    }
                    None => match target {
                        crate::game::game_object::AttachTarget::Object(target_id) => {
                            crate::game::effects::attach::attach_to_with_authority_and_events(
                                state, object_id, target_id, authority, events,
                            );
                        }
                        crate::game::game_object::AttachTarget::Player(player_id) => {
                            crate::game::effects::attach::attach_to_player_with_authority_and_events(
                                state, object_id, player_id, authority, events,
                            );
                        }
                    },
                }
            }
        }
        // CR 614.1c: Apply counters from replacement pipeline (e.g., saga lore counters,
        // planeswalker intrinsic loyalty, battle intrinsic defense).
        // CR 614.17c + CR 614.17d + CR 122.6: gated on `entered_battlefield`,
        // not `to == Battlefield`. When `move_to_zone` refused the entry (a
        // "can't enter the battlefield" static of the Grafdigger's Cage class,
        // or any other rejection that leaves the object in its origin zone), no
        // event put it onto the battlefield for an enters-with replacement to
        // modify: the object gets none of these counters, and its
        // `pending_etb_counters` are not consumed.
        if entered_battlefield {
            // CR 306.5c + CR 310.4c + CR 704.5i: the entrant's intrinsic loyalty/defense
            // ability was removed with its entry (the gate in
            // `seed_intrinsic_entry_counters`), so it enters with no such counters and its
            // loyalty/defense is 0; a present zero entry is the counter-tracked 0 the CR 613.1
            // re-derive reads (Xu-Ifit returning Grist, the Hunger Tide).
            if !entrant_abilities.own_abilities_apply() {
                if let Some(obj) = state.objects.get_mut(&object_id) {
                    let withheld = crate::game::printed_cards::intrinsic_face_entry_counters(
                        obj.printed_loyalty,
                        obj.loyalty,
                        None,
                        obj.defense,
                    );
                    for (kind, _) in withheld {
                        obj.counters.entry(kind).or_insert(0);
                    }
                }
            }
            let mut counters_to_apply = enter_with_counters;
            // CR 614.1c + CR 122.1: Apply additional counters from continuous
            // "[scope] creatures you control enter with an additional [counter]
            // counter on them" statics (Kalain, Bard Class, Gorma the Gullet,
            // Master Chef). These are replacement effects whose affected filter
            // matches the entering object; folded through the shared resolver so
            // counter-doubling replacements (Doubling Season, Hardened Scales)
            // see them too.
            let additional = enters_with_additional_counters_for_entry(
                state,
                object_id,
                &enters_with_additional_counter_statics,
                with_entry_effect.as_deref(),
            );
            counters_to_apply.extend(additional);
            // CR 614.1c: Apply pending ETB counters from delayed triggers
            // (e.g., "that creature enters with an additional +1/+1 counter").
            let pending: Vec<_> = state
                .pending_etb_counters
                .iter()
                .filter(|(oid, _, _)| *oid == object_id)
                .map(|(_, ct, n)| (ct.clone(), *n))
                .collect();
            let pending_etb_cleanup = if pending.is_empty() {
                None
            } else {
                Some(object_id)
            };
            counters_to_apply.extend(pending);
            // CR 614.1c + CR 122.6 + CR 614.5: all entry contributions of one
            // kind form ONE placement, so a counter replacement gets one
            // opportunity — not one per contributing row. Dual-kicker
            // Degavolver's (2, 1) rows consult Hardened Scales once as 3
            // (4 total), not twice (5 total). Mirrors the copy-entry
            // boundary, which coalesces before its own apply call.
            if counters_to_apply.len() > 1 {
                counters_to_apply =
                    crate::game::effects::counters::coalesce_entry_counters(counters_to_apply);
            } else {
                counters_to_apply.retain(|(_, count)| *count != 0);
            }
            // CR 603.6d + CR 614.1c + CR 122.6 + CR 614.5: counters of the roll's
            // kind given as the entrant enters are one placement with the roll's,
            // whatever put it onto the battlefield, so no counter choice of that kind
            // comes before the roll. Counters of any other kind stay here. CR 508.4:
            // an attacking entrant whose continuation pauses is seated by the
            // authority that resumes after it (`PausedEntryAttackSeat`).
            counters_to_apply =
                crate::game::engine_replacement::hand_entry_counters_to_as_enters_roll(
                    state,
                    object_id,
                    counters_to_apply,
                );
            if !counters_to_apply.is_empty()
                && !crate::game::engine_replacement::apply_etb_counters(
                    state,
                    object_id,
                    &counters_to_apply,
                    events,
                )
            {
                // CR 614.12a + CR 603.6d: the counter step of another kind paused
                // before the entrant's as-enters roll, so its entry is held from
                // here. CR 508.4: an owed seat now lives on that record, read by the
                // owner or the seat frame once the continuation completes, so the
                // counter step's own tail must not seat it as well.
                let seat_on_record = hold_entry_at_counter_pause(
                    state,
                    object_id,
                    &events[delivery_start..],
                    attack_seat,
                    enters_attacking,
                );
                return append_zone_delivery_tail_after_counter_pause(
                    state,
                    object_id,
                    from,
                    to,
                    cause,
                    source_id,
                    duration,
                    exile_controller,
                    exile_tracking,
                    drain,
                    enters_attacking && !seat_on_record,
                    pending_etb_cleanup,
                );
            }
            if pending_etb_cleanup.is_some() {
                state
                    .pending_etb_counters
                    .retain(|(oid, _, _)| *oid != object_id);
            }
        } else if to != Zone::Battlefield && !enter_with_counters.is_empty() {
            // CR 122.1: Effect-driven counters for non-battlefield
            // destinations — e.g., "exile it with three egg counters
            // on it" (Darigaaz Reincarnated), Delay's three time
            // counters (issue #8795). Apply directly via the shared
            // single-authority resolver so event emission and the
            // replacement consult stay consistent — where CR 109.2 /
            // CR 110.1 make "a permanent" replacements (Doubling
            // Season, Hardened Scales) decline a card that is not on
            // the battlefield (`replacement_valid_card_matches`, and
            // `object_replacement_candidate_applies` for a replacement
            // without a `valid_card`).
            if !crate::game::engine_replacement::apply_etb_counters(
                state,
                object_id,
                &enter_with_counters,
                events,
            ) {
                return append_zone_delivery_tail_after_counter_pause(
                    state,
                    object_id,
                    from,
                    to,
                    cause,
                    source_id,
                    duration,
                    exile_controller,
                    exile_tracking,
                    drain,
                    enters_attacking,
                    None,
                );
            }
        }
        let result = apply_zone_delivery_tail(
            state,
            object_id,
            from,
            to,
            cause,
            source_id,
            duration,
            exile_controller,
            exile_tracking,
            drain,
            library_placement.as_deref(),
            events,
        );
        if matches!(result, ZoneDeliveryResult::Done) && enters_attacking && entered_battlefield {
            let controller = state
                .objects
                .get(&object_id)
                .map(|object| object.controller)
                .expect("a settled battlefield entrant must exist");
            if let Some(player) = crate::game::combat::choose_entry_attack_target_or_enter(
                state, object_id, controller,
            ) {
                // CR 614.12a + CR 603.6d: under `CallerEpilogue` the as-enters roll
                // runs after this answer, so the entry is held from this prompt.
                if crate::game::engine_replacement::entrant_awaits_as_enters_roll(state, object_id)
                {
                    let _ = crate::game::engine_replacement::park_entry_before_its_continuation(
                        state,
                        object_id,
                        &events[delivery_start..],
                        crate::game::engine_replacement::OwedEntrySeat::NotOwed,
                    );
                }
                return ZoneDeliveryResult::NeedsChoice(player);
            }
        }
        // CR 508.4: the as-enters continuation paused, so the entry has not
        // completed and the entrant cannot be seated yet. Its parked entry records
        // the owed seat for the authority that resumes after it: the logical owner,
        // or the seat frame parked beneath the entry's child stack.
        if matches!(result, ZoneDeliveryResult::NeedsChoice(_))
            && entered_battlefield
            && matches!(
                attack_seat.owed(enters_attacking),
                crate::game::engine_replacement::OwedEntrySeat::Owed
            )
            && crate::game::engine_replacement::owe_entry_attack_seat(state, object_id)
        {
            attack_seat.park_seat_frame_for_stamp(state, object_id);
        }
        return result;
    }
    ZoneDeliveryResult::Done
}

/// CR 614.12a + CR 603.6d: a battlefield entry's counter step of another kind
/// paused before the entrant's as-enters roll, so the entry is held from here
/// (`delivery_events` is the delivery's own slice). CR 508.4: an owed seat is
/// stamped on that record, with the seat frame parked when no logical owner will
/// take it. Returns whether the seat now lives on the record.
fn hold_entry_at_counter_pause(
    state: &mut GameState,
    object_id: ObjectId,
    delivery_events: &[GameEvent],
    attack_seat: PausedEntryAttackSeat,
    enters_attacking: bool,
) -> bool {
    if !crate::game::engine_replacement::entrant_awaits_as_enters_roll(state, object_id) {
        return false;
    }
    let stamped = crate::game::engine_replacement::park_entry_before_its_continuation(
        state,
        object_id,
        delivery_events,
        attack_seat.owed(enters_attacking),
    );
    if stamped {
        attack_seat.park_seat_frame_for_stamp(state, object_id);
    }
    stamped
}

/// CR 508.4: an entrant whose as-enters continuation paused is seated by the owner
/// that resumes it, once its entry has completed. Returns the chooser when the
/// seat needs the controller's choice of what it attacks (CR 508.4a applies at
/// that choice).
pub(crate) fn seat_owed_entry_attacker(
    state: &mut GameState,
    owed: Option<(
        ObjectIncarnationRef,
        crate::types::ability::EntryAttackDestination,
    )>,
) -> Option<PlayerId> {
    // The stamp is the `AnyDefender` domain the seat itself offers.
    let (entrant, _) = owed?;
    if !entrant.is_current(state) {
        return None;
    }
    let controller = state
        .objects
        .get(&entrant.object_id)
        .filter(|object| object.zone == Zone::Battlefield)?
        .controller;
    crate::game::combat::choose_entry_attack_target_or_enter(state, entrant.object_id, controller)
}

/// CR 508.4: an entrant put onto the battlefield attacking joins combat once its
/// entry has completed; the seat frame wakes after the entry's whole child stack.
///
/// The frame leaves the stack before its seat asks anything, so the answer's
/// continuation resumes only what lies below it, and the seat happens once.
pub(crate) fn resume_entry_attack_seat(state: &mut GameState) {
    let Some(seat) = state
        .resolution_stack
        .take_active_entry_attack_seat()
        .expect("the seat resume consumes only the active seat frame")
    else {
        return;
    };
    let owed = crate::game::engine_replacement::take_owed_entry_attack_seat_of(state, seat.entrant);
    if let Some(player) = seat_owed_entry_attacker(state, owed) {
        // The seat raised `EntryAttackTargetChoice`; keep that prompt.
        replacement::park_waiting_for(state, player);
    }
}

/// CR 401.7: a stated library depth is bounded by the insertion/reorder authority.
fn library_position_index(position: &LibraryPosition) -> Option<usize> {
    match position {
        LibraryPosition::Top => Some(0),
        LibraryPosition::Bottom => None,
        LibraryPosition::NthFromTop { n } => Some(n.saturating_sub(1) as usize),
        // Evaluated depths arrive from the originating resolver. Preserve the
        // existing fallback for forms that never use this terminal path.
        LibraryPosition::BeneathTop { depth } => match depth {
            crate::types::ability::QuantityExpr::Fixed { value } => Some((*value).max(0) as usize),
            _ => None,
        },
        LibraryPosition::RandomWithinTop { .. } => None,
    }
}

fn replacement_pause_delivery_result(state: &GameState) -> ZoneDeliveryResult {
    match &state.waiting_for {
        WaitingFor::ReplacementChoice { player, .. }
        | WaitingFor::EntryControllerChoice { player, .. }
        // CR 614.12a: a Devour as-enters sacrifice surfaced its own
        // `EffectZoneChoice`; carry its chooser so the caller's `park_waiting_for`
        // doesn't clobber the already-surfaced prompt.
        | WaitingFor::EffectZoneChoice { player, .. }
        // CR 707.9 + CR 614.12a: enter-as-copy and other mid-entry choices
        // surface their own `WaitingFor` variant with the correct chooser.
        | WaitingFor::CopyTargetChoice { player, .. }
        | WaitingFor::ChooseOneOfBranch { player, .. }
        | WaitingFor::NamedChoice { player, .. }
        | WaitingFor::ReturnAsAuraTarget { player, .. } => ZoneDeliveryResult::NeedsChoice(*player),
        _ => ZoneDeliveryResult::NeedsChoice(state.active_player),
    }
}

/// Execute a single object zone-change through the full pipeline:
/// ProposedEvent → replacement → move → ExileLink → shuffle → layers_dirty.
///
/// Shared by both `resolve()` (targeted) and `resolve_all()` (mass) to ensure
/// identical behavior for replacement effects, exile tracking, and auto-shuffle.
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_zone_move(
    state: &mut GameState,
    obj_id: ObjectId,
    from_zone: Zone,
    dest_zone: Zone,
    source_id: ObjectId,
    duration: Option<&Duration>,
    enter_transformed: bool,
    enter_tapped: EtbTapState,
    enters_attacking: bool,
    controller_override: Option<PlayerId>,
    effect_enter_with_counters: &[(CounterType, u32)],
    face_down_profile: Option<&crate::types::ability::FaceDownProfile>,
    track_exiled_by_source: bool,
    library_placement: Option<LibraryPosition>,
    enter_attached_to: Option<AttachTarget>,
    events: &mut Vec<GameEvent>,
) -> ZoneMoveResult {
    execute_zone_move_with_terminal(
        state,
        obj_id,
        from_zone,
        dest_zone,
        source_id,
        duration,
        enter_transformed,
        enter_tapped,
        enters_attacking,
        controller_override,
        effect_enter_with_counters,
        face_down_profile,
        track_exiled_by_source,
        library_placement,
        enter_attached_to,
        events,
    )
    .into_zone_move_result()
}

/// Its callers are the single-pick branches of `change_zone::resolve`, which park
/// no logical owner. The caller fixes `attack_seat` (CR 508.4): it captures the
/// seat frame's boundary before the entry's Devour snapshot.
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_zone_move_with_controller(
    state: &mut GameState,
    obj_id: ObjectId,
    from_zone: Zone,
    dest_zone: Zone,
    source_id: ObjectId,
    duration: Option<&Duration>,
    enter_transformed: bool,
    enter_tapped: EtbTapState,
    enters_attacking: bool,
    attack_seat: PausedEntryAttackSeat,
    controller_override: Option<PlayerId>,
    effect_enter_with_counters: &[(CounterType, u32)],
    face_down_profile: Option<&crate::types::ability::FaceDownProfile>,
    face_down_in_exile: ExileConcealment,
    with_entry_effect: Option<&WithEntryEffect>,
    track_exiled_by_source: bool,
    library_placement: Option<LibraryPosition>,
    library_shuffle: LibraryShuffleMode,
    enter_attached_to: Option<AttachTarget>,
    exile_controller: Option<PlayerId>,
    actors: MoveActors,
    events: &mut Vec<GameEvent>,
) -> ZoneMoveResult {
    execute_zone_move_with_terminal_and_controller(
        state,
        obj_id,
        from_zone,
        dest_zone,
        source_id,
        duration,
        enter_transformed,
        enter_tapped,
        enters_attacking,
        attack_seat,
        controller_override,
        effect_enter_with_counters,
        face_down_profile,
        face_down_in_exile,
        with_entry_effect,
        // Its single-pick callers name their entry's host or carry no restriction.
        None,
        // A raw mover belongs to no logical entry event.
        &[],
        track_exiled_by_source,
        library_placement,
        library_shuffle,
        enter_attached_to,
        exile_controller,
        actors,
        None,
        events,
    )
    .into_zone_move_result()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_zone_move_with_terminal(
    state: &mut GameState,
    obj_id: ObjectId,
    from_zone: Zone,
    dest_zone: Zone,
    source_id: ObjectId,
    duration: Option<&Duration>,
    enter_transformed: bool,
    enter_tapped: EtbTapState,
    enters_attacking: bool,
    controller_override: Option<PlayerId>,
    effect_enter_with_counters: &[(CounterType, u32)],
    face_down_profile: Option<&crate::types::ability::FaceDownProfile>,
    track_exiled_by_source: bool,
    library_placement: Option<LibraryPosition>,
    enter_attached_to: Option<AttachTarget>,
    events: &mut Vec<GameEvent>,
) -> ZoneMoveTerminalResult {
    // CR 508.4: a raw mover parks no logical owner; its seat frame's boundary is
    // captured before its replacement consult.
    let attack_seat = PausedEntryAttackSeat::seat_frame(state);
    execute_zone_move_with_terminal_and_controller(
        state,
        obj_id,
        from_zone,
        dest_zone,
        source_id,
        duration,
        enter_transformed,
        enter_tapped,
        enters_attacking,
        attack_seat,
        controller_override,
        effect_enter_with_counters,
        face_down_profile,
        ExileConcealment::Public,
        // A raw mover carries no with-entry effect and no host restriction.
        None,
        None,
        &[],
        track_exiled_by_source,
        library_placement,
        LibraryShuffleMode::PerObject,
        enter_attached_to,
        None,
        MoveActors::NONE,
        None,
        events,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_zone_move_with_terminal_and_controller(
    state: &mut GameState,
    obj_id: ObjectId,
    from_zone: Zone,
    dest_zone: Zone,
    source_id: ObjectId,
    duration: Option<&Duration>,
    enter_transformed: bool,
    enter_tapped: EtbTapState,
    enters_attacking: bool,
    attack_seat: PausedEntryAttackSeat,
    controller_override: Option<PlayerId>,
    effect_enter_with_counters: &[(CounterType, u32)],
    face_down_profile: Option<&crate::types::ability::FaceDownProfile>,
    face_down_in_exile: ExileConcealment,
    with_entry_effect: Option<&WithEntryEffect>,
    // CR 303.4f: the instruction's restriction on an entering Aura's host.
    host_restriction: Option<&EntryHostRestriction>,
    // CR 614.4 + CR 614.12: the announced members of this move's entry event.
    event_members: &[ObjectIncarnationRef],
    track_exiled_by_source: bool,
    library_placement: Option<LibraryPosition>,
    library_shuffle: LibraryShuffleMode,
    enter_attached_to: Option<AttachTarget>,
    exile_controller: Option<PlayerId>,
    actors: MoveActors,
    // CR 730.3: the logical owner that announced this member's move, if any.
    owner: Option<MemberDeliveryOwner>,
    events: &mut Vec<GameEvent>,
) -> ZoneMoveTerminalResult {
    execute_zone_move_with_applied_terminal(
        state,
        obj_id,
        from_zone,
        dest_zone,
        source_id,
        duration,
        enter_transformed,
        enter_tapped,
        enters_attacking,
        attack_seat,
        controller_override,
        effect_enter_with_counters,
        face_down_profile,
        face_down_in_exile,
        with_entry_effect,
        host_restriction,
        event_members,
        crate::types::zones::ChainReferentIntent::Silent,
        track_exiled_by_source,
        library_placement,
        library_shuffle,
        enter_attached_to,
        exile_controller,
        actors,
        HashSet::new(),
        owner,
        events,
    )
}

/// CR 306.5b + CR 310.4b + CR 614.1c: Seed the intrinsic "enters with N
/// counters" replacement onto a proposed non-cast battlefield `ZoneChange`
/// when a planeswalker or battle enters the battlefield (effect-driven entry
/// — bounce-return, reanimate, blink, etc. — and the sandbox entry). The
/// counters ride the proposal, so `replacement::replace_event` sees them (an
/// enters-as-copy replacement retargets them) and the delivery tail's
/// `apply_etb_counters` applies Doubling Season class replacements
/// (CR 614.1a) and any CR 616.1 order choice to them.
///
/// Called before `replacement::replace_event` by the effect-driven pipeline
/// (`execute_zone_move_with_applied_terminal`) and the sandbox entry
/// (`engine_debug::enter_battlefield_with_etb`). Spell resolution
/// (`stack::resolve_top`) and land play (`engine::commit_land_play`) seed
/// their own proposals; the former binds the resolving spell's X (CR 107.3m).
///
/// CR 708.2a + CR 708.3: the INTRINSIC seeding is skipped for a face-down
/// entry — the object enters as the profile's body (a 2/2 creature) with no
/// loyalty/defense characteristic, so a manifested planeswalker card must not
/// enter with loyalty counters (issue #7822). Only the intrinsic half is
/// gated: an effect explicitly instructing entry counters on a face-down
/// entrant is a separate instruction whose counters are markers on the
/// resulting object (CR 122.1) and must survive; callers add those after this
/// seeding. The gate reads the proposal, so the caller must stamp
/// `face_down_profile` (and `enter_transformed`) on it first. Likewise the
/// seeding is skipped when the proposal's carried `with_entry_effect` (read
/// through the derived [`EntrantAbilities`] view) removes the entrant's
/// abilities with its entry (CR 611.2e; Xu-Ifit, Osteoharmonist's "has no
/// abilities") — the caller stamps it first, and delivery records the withheld
/// kinds at zero.
///
/// CR 712.14a + CR 712.18: A permanent entering transformed (e.g. a
/// double-faced card exiled and returned with its back face up, like a
/// creature-front // planeswalker-back DFC) will have its back face's
/// characteristics on the battlefield. The physical face swap happens later in
/// `deliver_replaced_zone_change`, so the entrant still shows its front face
/// here — read the back face's printed loyalty/defense directly so
/// CR 306.5b/310.4b seeds the counter map (the source of truth per CR 306.5c).
/// Without this a transforming planeswalker enters with 0 loyalty counters and
/// dies immediately to CR 704.5i. Ravenous (front-face cast-time) does not
/// apply to an effect-driven transformed entry, so only face counters are
/// seeded. CR 714.3a: a back-face Saga's lore counter comes from its own
/// replacement via the CR 614.12 projection
/// (`replacement::stage_transformed_entry_projection`), not from this seeding.
pub(crate) fn seed_intrinsic_entry_counters(state: &GameState, proposed: &mut ProposedEvent) {
    let ProposedEvent::ZoneChange {
        object_id,
        to: Zone::Battlefield,
        enter_transformed,
        face_down_profile: None,
        enter_with_counters,
        with_entry_effect,
        ..
    } = proposed
    else {
        return;
    };
    // CR 306.5b + CR 310.4b + CR 702.156a: intrinsic entry counters (loyalty,
    // defense, Ravenous) come from abilities; CR 611.2e + CR 613.1f: a
    // same-resolution "has no abilities" effect removes them before they apply.
    // A Saga's CR 714.3a lore counter is its own replacement and is withheld by
    // the candidate gate in replacement.rs.
    if !EntrantAbilities::of(with_entry_effect.as_deref()).own_abilities_apply() {
        return;
    }
    let Some(obj) = state
        .liminal_entries
        .get(object_id)
        .map(|entry| entry.object.projected())
        .or_else(|| state.objects.get(object_id))
    else {
        return;
    };
    let intrinsic = match (*enter_transformed, obj.back_face.as_ref()) {
        (true, Some(back)) => crate::game::printed_cards::intrinsic_face_entry_counters(
            back.printed_loyalty,
            back.loyalty,
            None,
            back.defense,
        ),
        _ => crate::game::printed_cards::intrinsic_etb_counters(obj, None),
    };
    enter_with_counters.extend(intrinsic);
}

/// CR 712.14a + CR 400.7 + CR 701.24c + CR 614.1 + CR 306.5b: build the exact
/// pre-consult proposal for one effect-driven zone move. Shared by the legacy
/// mover and the staged batch member so both apply the same guards, entry
/// modifications, intrinsic loyalty/defense seeding and effect counters.
///
/// Returns `None` for a missing object or primitive zone-move no-op, an entry
/// under a departed controller, a prohibited transformed entry, or an
/// unpositioned same-library request. Both consumers classify it as Remained.
#[allow(clippy::too_many_arguments)]
fn prepare_zone_move_proposal(
    state: &GameState,
    obj_id: ObjectId,
    from_zone: Zone,
    dest_zone: Zone,
    source_id: ObjectId,
    enter_transformed: bool,
    enter_tapped: EtbTapState,
    enters_attacking: bool,
    controller_override: Option<PlayerId>,
    effect_enter_with_counters: &[(CounterType, u32)],
    face_down_profile: Option<&crate::types::ability::FaceDownProfile>,
    face_down_in_exile: ExileConcealment,
    // CR 611.2e + CR 614.12: the same-resolution "is/has" effect that applies with the
    // entry; stamped on the proposal before the seed.
    with_entry_effect: Option<&WithEntryEffect>,
    // CR 303.4f: the instruction's restriction on an entering Aura's host; stamped on the
    // proposal for the host choice.
    host_restriction: Option<&EntryHostRestriction>,
    // CR 614.4 + CR 614.12: every announced member of the entry event this move belongs to,
    // as it was when the event began (`LogicalZoneChangeGroup::announced_members`); `&[]`
    // for a move outside a logical group.
    event_members: &[ObjectIncarnationRef],
    chain_referent: crate::types::zones::ChainReferentIntent,
    library_placement: Option<LibraryPosition>,
    // CR 701.24a + CR 730.3: whether `library_placement` is the transient
    // position of a terminal-shuffle operation.
    library_shuffle: LibraryShuffleMode,
    enter_attached_to: Option<AttachTarget>,
    // CR 608.2c: the player performing this move and, apart, the
    // ownership input (`MoveActors`).
    actors: MoveActors,
    replacement_applied: HashSet<AppliedReplacementKey>,
) -> Option<ProposedEvent> {
    let object = state.objects.get(&obj_id)?;
    // CR 111.8 + CR 400.6 + CR 603.6d + CR 614.12: the shared primitive
    // no-op guard must precede both replacement consultation and entry-counter
    // seeding. Legacy and staged effect-driven members use this proposal seam.
    if zone_move_is_primitive_noop(state, object, dest_zone) {
        return None;
    }
    if entry_controller_has_left(state, object, dest_zone, controller_override) {
        return None;
    }
    // CR 712.14a: A single-faced object instructed to enter transformed
    // cannot enter the battlefield. A single-faced copy of a transforming
    // Saga therefore remains in exile after its final chapter resolves.
    if dest_zone == Zone::Battlefield
        && enter_transformed
        && state
            .objects
            .get(&obj_id)
            .is_some_and(|obj| obj.back_face.is_none())
    {
        return None;
    }
    // CR 400.7 + CR 701.24c: a library card put into its own library at no stated
    // position does not change zones; a shuffle the instruction names is its own step.
    if from_zone == Zone::Library && dest_zone == Zone::Library && library_placement.is_none() {
        return None;
    }
    // Boss-stage Horde (Turtle Team-Up booklet, printed p. 7): Boss-owned
    // cards bound for hand go to their graveyard "instead". Normalize the
    // PROPOSED destination — before `replace_event` consults — so
    // graveyard-scoped replacements (Rest in Peace) observe the real
    // destination and survive CR 616.1 ordering pauses on the parked event.
    // CR 400.6 applies replacements before the move happens; CR 616.1f
    // repeats the process for effects that would now be applicable. The
    // classic top-of-library redirect stays a mover-level mapping in
    // `zones::move_to_zone` (unchanged); that mover also keeps this mapping
    // as a backstop for consult-bypassing paths. The object exists (the
    // missing-object arm returned above), so the owner read is total.
    let dest_zone = {
        let owner = state.objects.get(&obj_id).map(|obj| obj.owner);
        owner.map_or(dest_zone, |owner| {
            zones::boss_hand_redirect_destination(state, owner, dest_zone)
        })
    };
    let mut proposed = ProposedEvent::zone_change(obj_id, from_zone, dest_zone, Some(source_id));
    if let ProposedEvent::ZoneChange {
        applied,
        library_placement: placement,
        face_down_in_exile: ref mut conceal_in_exile,
        chain_referent: ref mut intent,
        performed_by: ref mut performer,
        with_entry_effect: ref mut carried,
        host_restriction: ref mut carried_restriction,
        ref mut co_entrants,
        ownership_actor: ref mut ownership,
        library_shuffle: ref mut shuffle_mode,
        ..
    } = &mut proposed
    {
        *placement = library_placement.map(Box::new);
        *applied = replacement_applied;
        *conceal_in_exile = face_down_in_exile;
        *intent = chain_referent;
        *performer = actors.performed_by;
        *ownership = actors.ownership_actor.into();
        // CR 611.2e + CR 614.12: stamped before `seed_intrinsic_entry_counters` and
        // `replace_event` read it, and carried through every replacement pass and pause.
        *carried = with_entry_effect.cloned().map(Box::new);
        // CR 303.4f: carried through every replacement pass and pause to the host choice.
        *carried_restriction = host_restriction.cloned().map(Box::new);
        // CR 614.4 + CR 614.12: a battlefield entry carries the other members of its event, so a
        // member delivered earlier is never a replacement source for this one (see `CoEntrants`).
        if dest_zone == Zone::Battlefield {
            *co_entrants = CoEntrants::for_entrant(event_members, obj_id);
        }
        *shuffle_mode = library_shuffle;
    }

    // CR 712.14a: Set enter_transformed on the proposed event so replacement
    // effects preserve it through the pipeline.
    if enter_transformed {
        if let ProposedEvent::ZoneChange {
            enter_transformed: ref mut et,
            ..
        } = proposed
        {
            *et = true;
        }
    }

    // CR 614.1: Seed the three-state ETB tap-state directly onto the proposed
    // event so the replacement pipeline preserves it.
    if !enter_tapped.is_unspecified() {
        if let ProposedEvent::ZoneChange {
            enter_tapped: ref mut et,
            ..
        } = proposed
        {
            *et = enter_tapped;
        }
    }

    if enters_attacking {
        if let ProposedEvent::ZoneChange {
            enters_attacking: ref mut entering_attacking,
            ..
        } = proposed
        {
            *entering_attacking = true;
        }
    }

    // CR 110.2a: Set controller_override on the proposed event so replacement
    // effects see the correct controller through the pipeline.
    if let Some(ctrl) = controller_override {
        if let ProposedEvent::ZoneChange {
            controller_override: ref mut co,
            ..
        } = proposed
        {
            *co = Some(ctrl);
        }
    }

    // CR 708.2a + CR 708.3: Carry the face-down profile on the proposed event.
    if let Some(profile) = face_down_profile {
        if let ProposedEvent::ZoneChange {
            face_down_profile: ref mut fdp,
            ..
        } = proposed
        {
            *fdp = Some(Box::new(profile.clone()));
        }
    }

    if let Some(attach_to) = enter_attached_to {
        if let ProposedEvent::ZoneChange {
            attach_to: ref mut at,
            ..
        } = proposed
        {
            *at = Some(attach_to);
        }
    }

    // CR 306.5b + CR 310.4b + CR 614.1c: seed the intrinsic loyalty/defense
    // counters onto the proposal; the transformed and face-down stamps above
    // are read by the helper's gates.
    seed_intrinsic_entry_counters(state, &mut proposed);
    // CR 122.1 + CR 614.1c: effect-driven enter-with-counters apply to every
    // entry; non-battlefield destinations carry them to `apply_etb_counters`.
    if !effect_enter_with_counters.is_empty() {
        if let ProposedEvent::ZoneChange {
            enter_with_counters,
            ..
        } = &mut proposed
        {
            enter_with_counters.extend(effect_enter_with_counters.iter().cloned());
        }
    }

    Some(proposed)
}

/// CR 701.20b + CR 701.20d + CR 400.7: a card already in the library put into its own
/// library does not change zones. When a placement position is stated, reorder it within
/// the library through the library authority without constructing a zone-change proposal
/// or consulting replacements. Without a stated position it remains in place. The single
/// authority for both movers (the legacy per-member mover and the staged consultation).
/// CR 701.24b: Placing a found card within its own library is a synchronous
/// reorder through the same authority as the zone movers.
pub(crate) fn place_within_own_library(
    state: &mut GameState,
    member: ObjectIncarnationRef,
    position: &LibraryPosition,
    events: &mut Vec<GameEvent>,
) -> Option<ZoneMoveCompletion> {
    let object = state.objects.get(&member.object_id)?;
    if object.incarnation != member.incarnation || object.zone != Zone::Library {
        return None;
    }
    Some(library_to_library_completion(
        state,
        member.object_id,
        member,
        Some(position),
        events,
    ))
}

fn library_to_library_completion(
    state: &mut GameState,
    obj_id: ObjectId,
    member: ObjectIncarnationRef,
    placement: Option<&LibraryPosition>,
    events: &mut Vec<GameEvent>,
) -> ZoneMoveCompletion {
    let Some(position) = placement else {
        return ZoneMoveCompletion::Remained;
    };
    let index = match position {
        LibraryPosition::Top => Some(0),
        LibraryPosition::Bottom => None,
        LibraryPosition::NthFromTop { n } => Some(n.saturating_sub(1) as usize),
        LibraryPosition::BeneathTop { depth } => match depth {
            crate::types::ability::QuantityExpr::Fixed { value } => Some((*value).max(0) as usize),
            _ => None,
        },
        LibraryPosition::RandomWithinTop { .. } => None,
    };
    let delivery_start = events.len();
    zones::move_to_library_at_index(state, obj_id, index, events);
    zone_move_completion_from_delivery(member, &events[delivery_start..])
}

#[allow(clippy::too_many_arguments)]
fn execute_zone_move_with_applied_terminal(
    state: &mut GameState,
    obj_id: ObjectId,
    from_zone: Zone,
    dest_zone: Zone,
    source_id: ObjectId,
    duration: Option<&Duration>,
    enter_transformed: bool,
    enter_tapped: EtbTapState,
    enters_attacking: bool,
    // CR 508.4: who seats an attacking entrant whose as-enters continuation
    // pauses; passed to both deliveries below.
    attack_seat: PausedEntryAttackSeat,
    controller_override: Option<PlayerId>,
    effect_enter_with_counters: &[(CounterType, u32)],
    face_down_profile: Option<&crate::types::ability::FaceDownProfile>,
    face_down_in_exile: ExileConcealment,
    // CR 611.2e + CR 614.12: the same-resolution "is/has" effect that applies with the
    // entry; stamped on the proposal before the seed.
    with_entry_effect: Option<&WithEntryEffect>,
    // CR 303.4f: the instruction's restriction on an entering Aura's host.
    host_restriction: Option<&EntryHostRestriction>,
    // CR 614.4 + CR 614.12: every announced member of the entry event this move belongs to.
    event_members: &[ObjectIncarnationRef],
    chain_referent: crate::types::zones::ChainReferentIntent,
    track_exiled_by_source: bool,
    library_placement: Option<LibraryPosition>,
    // CR 701.24a + CR 730.3: whether `library_placement` is the transient
    // position of a terminal-shuffle operation.
    library_shuffle: LibraryShuffleMode,
    enter_attached_to: Option<AttachTarget>,
    exile_controller: Option<PlayerId>,
    // CR 608.2c: the player performing this move and, apart, the
    // ownership input (`MoveActors`).
    actors: MoveActors,
    replacement_applied: HashSet<AppliedReplacementKey>,
    owner: Option<MemberDeliveryOwner>,
    events: &mut Vec<GameEvent>,
) -> ZoneMoveTerminalResult {
    let Some(member) = state
        .objects
        .get(&obj_id)
        .map(ObjectIncarnationRef::from_object)
    else {
        return ZoneMoveTerminalResult::Completed(ZoneMoveCompletion::Remained);
    };
    if from_zone == Zone::Library && dest_zone == Zone::Library {
        return ZoneMoveTerminalResult::Completed(library_to_library_completion(
            state,
            obj_id,
            member,
            library_placement.as_ref(),
            events,
        ));
    }
    let Some(proposed) = prepare_zone_move_proposal(
        state,
        obj_id,
        from_zone,
        dest_zone,
        source_id,
        enter_transformed,
        enter_tapped,
        enters_attacking,
        controller_override,
        effect_enter_with_counters,
        face_down_profile,
        face_down_in_exile,
        with_entry_effect,
        host_restriction,
        event_members,
        chain_referent,
        library_placement.clone(),
        library_shuffle,
        enter_attached_to,
        actors,
        replacement_applied,
    ) else {
        return ZoneMoveTerminalResult::Completed(ZoneMoveCompletion::Remained);
    };

    // KNOWN GAP (CR 614.12, documented deferral): for a FACE-DOWN battlefield
    // entry (the proposal carries `face_down_profile`), this consult runs the
    // replacement matchers against the object's PRINTED characteristics, but
    // CR 614.12 requires checking "the characteristics of the permanent as it
    // would exist on the battlefield" — for a morph/manifest entry that is the
    // face-down 2/2 with no name, types, or subtypes (CR 708.2a). A type- or
    // name-keyed entry replacement (e.g. a Wizard-scoped "Wizards you control
    // enter with a +1/+1 counter") therefore wrongly matches a face-down
    // printed Wizard, and a name/type-scoped redirect wrongly applies to an
    // entry that should look like a blank 2/2. Narrow class today (the common
    // enter-tapped/counter statics are type-agnostic or creature-scoped, which
    // the face-down 2/2 still satisfies); fixing it requires the matcher pass
    // to evaluate filters against the profile-projected characteristics when
    // `face_down_profile` is present.
    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(event) => {
            // R4c (b): the Aura-host post-replace consult and the delivery tail
            // are one shared seam (`deliver_replaced_zone_change_with_aura_host`)
            // used by both this legacy mover and the staged ChangeZone batch, so
            // the prompt, the unhosted disposition and the sole-host attach
            // cannot drift between the two producers.
            match deliver_replaced_zone_change_with_aura_host(
                state,
                obj_id,
                member,
                event,
                Some(source_id),
                duration,
                exile_controller,
                track_exiled_by_source,
                attack_seat,
                None,
                owner,
                events,
            ) {
                AuraAwareZoneDelivery::Completed(completion) => {
                    ZoneMoveTerminalResult::Completed(completion)
                }
                AuraAwareZoneDelivery::NeedsChoice(player) => {
                    ZoneMoveTerminalResult::NeedsChoice(player)
                }
                AuraAwareZoneDelivery::NeedsAuraHostChoice => {
                    ZoneMoveTerminalResult::NeedsAuraAttachmentChoice
                }
            }
        }
        ReplacementResult::Prevented => {
            ZoneMoveTerminalResult::Completed(ZoneMoveCompletion::Prevented)
        }
        ReplacementResult::NeedsChoice(player) => {
            // CR 616.1: `replace_event` sets only `pending_replacement` — the
            // wait-state was historically each caller's to set, and callers that
            // forgot stranded the object as a zone ghost (move parked in
            // `pending_replacement`, prompt never surfaced because the engine
            // gates `ChooseReplacement` on the wait state). Park HERE, at the
            // single unparked origin, so every single-move caller (counter,
            // bounce, seek, and all future migrations) is safe by construction.
            //
            // Idempotence: callers that still set the wait state themselves
            // (change_zone's `park_waiting_for` arms, end_phase /
            // exile_from_top_until's `replacement_choice_waiting_for`) recompute
            // the identical value from the same `pending_replacement`.
            // `park_waiting_for` also keeps the CR 614.12a devour guard: it
            // never clobbers an already-surfaced `EffectZoneChoice`. The
            // delivery-tail NeedsChoice path above is NOT parked here — its
            // wait state is already set by the counter-pause / devour machinery
            // (`replacement_pause_delivery_result` reads it).
            if let Some(pending) = state.pending_replacement.as_mut() {
                pending.exile_controller = exile_controller;
                pending.exile_duration = duration.cloned().map(Box::new);
                pending.exile_tracking = if track_exiled_by_source {
                    ZoneDeliveryExileTracking::TrackBySource
                } else {
                    ZoneDeliveryExileTracking::None
                };
            }
            state.waiting_for = replacement::replacement_choice_waiting_for(player, state);
            ZoneMoveTerminalResult::NeedsChoice(player)
        }
    }
}

#[cfg(test)]
mod announced_spell_residency_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{Effect, ResolvedAbility};
    use crate::types::game_state::{StackEntry, StackEntryKind};
    use crate::types::identifiers::CardId;

    #[test]
    fn casting_to_stack_rejects_same_id_activated_ability_entry() {
        let mut state = GameState::new_two_player(42);
        let object_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Activated Source".to_string(),
            Zone::Exile,
        );
        state.objects.get_mut(&object_id).unwrap().is_token = true;
        state.stack.push_back(StackEntry {
            id: object_id,
            source_id: object_id,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: object_id,
                ability: Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    vec![],
                    object_id,
                    PlayerId(0),
                )),
            },
        });
        assert_eq!(state.objects[&object_id].zone, Zone::Exile);
        assert!(state.stack.iter().any(|entry| {
            entry.id == object_id && matches!(entry.kind, StackEntryKind::ActivatedAbility { .. })
        }));

        // CR 109.1 / CR 602.2a: A same-id activated ability is a distinct
        // noncard stack object, so it cannot satisfy the spell-residency gate.
        let mut events = Vec::new();
        let result = move_object_with_terminal(
            &mut state,
            ZoneMoveRequest::casting_to_stack(object_id, object_id, PlayerId(0)),
            &[],
            &mut events,
        );

        assert!(matches!(
            result,
            ZoneMoveTerminalResult::Completed(ZoneMoveCompletion::Remained)
        ));
        assert_eq!(state.objects[&object_id].zone, Zone::Exile);
        assert!(events.is_empty());
    }
}

#[cfg(test)]
mod w3_library_placement_tests {
    use super::*;
    use crate::game::effects::resolve_ability_chain;
    use crate::game::engine::{apply, apply_as_current};
    use crate::game::scenario::{GameScenario, P0};
    use crate::game::zones::create_object;
    use crate::types::ability::ReplacementCondition;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, QuantityExpr, ReplacementDefinition, ReplacementMode,
        SearchSelectionConstraint, TargetFilter, TypeFilter, TypedFilter,
    };
    use crate::types::actions::{AlternativeCastDecision, GameAction};
    use crate::types::game_state::{CastingVariant, PersistedGameState};
    use crate::types::identifiers::CardId;
    use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
    use crate::types::phase::Phase;
    use crate::types::replacements::ReplacementEvent;
    use crate::types::resolution::{ResolutionFrame, ResolutionStateWire};

    fn event_placement(event: &ProposedEvent) -> Option<LibraryPosition> {
        let ProposedEvent::ZoneChange {
            library_placement, ..
        } = event
        else {
            panic!("expected a zone-change proposal");
        };
        library_placement.as_deref().cloned()
    }

    fn assert_finished(state: &GameState) {
        assert!(state.pending_replacement.is_none());
        assert!(state.active_batch_delivery().is_none());
        assert!(state.stack.is_empty());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    fn assert_no_shuffle(events: &[GameEvent]) {
        assert!(!events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerPerformedAction {
                action: crate::types::events::PlayerActionKind::ShuffledLibrary,
                ..
            }
        )));
    }

    fn library_fixture(count: usize) -> (GameState, ObjectId, Vec<ObjectId>) {
        let mut state = GameState::new_two_player(42);
        let sentinels: Vec<_> = (0..count)
            .map(|n| {
                create_object(
                    &mut state,
                    CardId(n as u64 + 1),
                    PlayerId(0),
                    format!("Sentinel {n}"),
                    Zone::Library,
                )
            })
            .collect();
        state.players[0].library = sentinels.iter().copied().collect();
        let card = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Placed".into(),
            Zone::Graveyard,
        );
        (state, card, sentinels)
    }

    fn install_optional_library_redirect(state: &mut GameState) -> ObjectId {
        let source = create_object(
            state,
            CardId(101),
            PlayerId(0),
            "Synthetic positional consult".into(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions
            .push(optional_zone_redirect(Zone::Library, Zone::Exile));
        source
    }

    fn assert_parked_position(
        state: &GameState,
        card: ObjectId,
        position: Option<LibraryPosition>,
    ) {
        let pending = state
            .pending_replacement
            .as_ref()
            .expect("required replacement pause");
        assert!(
            matches!(&pending.proposed, ProposedEvent::ZoneChange { object_id, to: Zone::Library, .. } if *object_id == card)
        );
        assert_eq!(event_placement(&pending.proposed), position);
        assert!(!pending.candidates.is_empty());
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice {
                player: PlayerId(0),
                ..
            }
        ));
    }

    /// Verify the active component child exposes its exact original parent,
    /// then prove the same relation survives a full save/restore.
    fn check_and_restore_component_parent(state: &mut GameState, survivor: ObjectIncarnationRef) {
        let relation = state
            .active_batch_delivery()
            .and_then(|batch| batch.component_delivery_parent.clone())
            .expect("component child retains its original parent relation");
        assert_eq!(relation.member, survivor);
        assert!(matches!(
            &relation.expected_event,
            ProposedEvent::ZoneChange { object_id, .. } if *object_id == survivor.object_id
        ));
        let parent = state
            .resolution_stack
            .batch_delivery_owner_mut(relation.parent_group_id)
            .expect("child exposes its identified original parent");
        assert!(parent.paused_current.as_ref().is_some_and(|paused| {
            paused.captures(relation.member, &relation.expected_event)
                && paused.terminal_completion.is_none()
        }));
        let wire = serde_json::to_value(&*state).expect("component pause serializes");
        let mut restored: GameState =
            serde_json::from_value(wire).expect("component pause restores");
        let restored_relation = restored
            .active_batch_delivery()
            .and_then(|batch| batch.component_delivery_parent.clone())
            .expect("restored component child retains its relation");
        assert_eq!(restored_relation, relation);
        restored
            .resolution_stack
            .batch_delivery_owner_mut(relation.parent_group_id)
            .expect("restored child exposes its identified original parent");
        *state = restored;
    }

    #[test]
    fn canonical_placement_is_seeded_by_both_producers_before_consultation() {
        for position in [
            LibraryPosition::Top,
            LibraryPosition::Bottom,
            LibraryPosition::NthFromTop { n: 2 },
        ] {
            let (mut state, card, sentinels) = library_fixture(3);
            let source = install_optional_library_redirect(&mut state);
            let mut other = state.clone();
            assert!(matches!(
                move_object(
                    &mut state,
                    ZoneMoveRequest::effect(card, Zone::Library, source)
                        .at_library_position(position.clone()),
                    &mut Vec::new()
                ),
                ZoneMoveResult::NeedsChoice(PlayerId(0))
            ));
            assert!(matches!(
                execute_zone_move_with_terminal_and_controller(
                    &mut other,
                    card,
                    Zone::Graveyard,
                    Zone::Library,
                    source,
                    None,
                    false,
                    EtbTapState::Unspecified,
                    false,
                    PausedEntryAttackSeat::DeliverySeat,
                    None,
                    &[],
                    None,
                    ExileConcealment::Public,
                    None,
                    None,
                    &[],
                    false,
                    Some(position.clone()),
                    LibraryShuffleMode::PerObject,
                    None,
                    None,
                    MoveActors::NONE,
                    None,
                    &mut Vec::new(),
                ),
                ZoneMoveTerminalResult::NeedsChoice(PlayerId(0))
            ));
            for state in [&mut state, &mut other] {
                assert_parked_position(state, card, Some(position.clone()));
                assert_eq!(state.objects[&card].zone, Zone::Graveyard);
                assert_eq!(
                    state.players[0].library.iter().copied().collect::<Vec<_>>(),
                    sentinels
                );
                let result =
                    apply_as_current(state, GameAction::ChooseReplacement { index: 1 }).unwrap();
                let mut expected = sentinels.clone();
                expected.insert(
                    library_position_index(&position)
                        .unwrap_or(expected.len())
                        .min(expected.len()),
                    card,
                );
                assert_eq!(
                    state.players[0].library.iter().copied().collect::<Vec<_>>(),
                    expected
                );
                assert_no_shuffle(&result.events);
                assert_finished(state);
            }
        }
        let (mut state, card, _) = library_fixture(0);
        assert!(matches!(
            move_object_with_terminal(
                &mut state,
                ZoneMoveRequest::effect(ObjectId(u64::MAX), Zone::Library, card)
                    .at_library_position(LibraryPosition::Top),
                &[],
                &mut Vec::new()
            ),
            ZoneMoveTerminalResult::Completed(ZoneMoveCompletion::Remained)
        ));
        assert!(matches!(
            move_object(
                &mut state,
                ZoneMoveRequest::effect(card, Zone::Library, card)
                    .at_library_position(LibraryPosition::Top),
                &mut Vec::new()
            ),
            ZoneMoveResult::Done
        ));
        assert_eq!(state.players[0].library.front(), Some(&card));
    }

    #[test]
    fn approved_event_is_the_only_terminal_placement_authority() {
        for count in [0, 1, 3] {
            for position in [
                Some(LibraryPosition::Top),
                Some(LibraryPosition::Bottom),
                Some(LibraryPosition::NthFromTop { n: 2 }),
                None,
            ] {
                let (mut state, card, sentinels) = library_fixture(count);
                let mut event =
                    ProposedEvent::zone_change(card, Zone::Graveyard, Zone::Library, Some(card));
                if let ProposedEvent::ZoneChange {
                    library_placement, ..
                } = &mut event
                {
                    *library_placement = position.clone().map(Box::new);
                }
                assert_eq!(event_placement(&event), position);
                let mut events = Vec::new();
                let approved = ApprovedZoneChange::approve_post_replacement(event).unwrap();
                assert!(matches!(
                    deliver(
                        &mut state,
                        approved,
                        DeliveryCtx {
                            source_id: Some(card),
                            exile_links: ExileLinkSpec::default(),
                            drain: PostReplacementDrainOwner::DeliveryTail,
                        },
                        &mut events
                    ),
                    ZoneDeliveryResult::Done
                ));
                assert_eq!(state.objects[&card].zone, Zone::Library);
                assert_eq!(events.iter().filter(|e| matches!(e, GameEvent::ZoneChanged { object_id, .. } if *object_id == card)).count(), 1);
                if let Some(position) = position {
                    let mut expected = sentinels;
                    expected.insert(
                        library_position_index(&position)
                            .unwrap_or(expected.len())
                            .min(expected.len()),
                        card,
                    );
                    assert_eq!(
                        state.players[0].library.iter().copied().collect::<Vec<_>>(),
                        expected
                    );
                    assert_no_shuffle(&events);
                } else {
                    // A null event placement selects the placement-less delivery
                    // convention: the tail's auto-shuffle (CR 701.24a).
                    assert!(events.iter().any(|e| matches!(
                        e,
                        GameEvent::PlayerPerformedAction {
                            action: crate::types::events::PlayerActionKind::ShuffledLibrary,
                            ..
                        }
                    )));
                }
            }
        }
        let (mut state, card, sentinels) = library_fixture(3);
        let event = ProposedEvent::zone_change(card, Zone::Graveyard, Zone::Exile, Some(card));
        assert_eq!(event_placement(&event), None);
        let mut events = Vec::new();
        deliver_replaced_zone_change(
            &mut state,
            event,
            Some(card),
            None,
            None,
            false,
            PostReplacementDrainOwner::DeliveryTail,
            &mut events,
        );
        assert_eq!(state.objects[&card].zone, Zone::Exile);
        assert_eq!(
            state.players[0].library.iter().copied().collect::<Vec<_>>(),
            sentinels
        );
        assert_no_shuffle(&events);
    }

    #[test]
    fn paused_producer_restoration_distinguishes_absent_null_and_current_position() {
        let (mut state, card, sentinels) = library_fixture(3);
        let source = install_optional_library_redirect(&mut state);
        move_object(
            &mut state,
            ZoneMoveRequest::effect(card, Zone::Library, source)
                .at_library_position(LibraryPosition::Top),
            &mut Vec::new(),
        );
        assert_parked_position(&state, card, Some(LibraryPosition::Top));
        for current in [
            None,
            Some(serde_json::Value::Null),
            Some(serde_json::to_value(LibraryPosition::Bottom).unwrap()),
        ] {
            let expected = match &current {
                None => Some(LibraryPosition::Top),
                Some(serde_json::Value::Null) => None,
                Some(_) => Some(LibraryPosition::Bottom),
            };
            let mut wire = serde_json::to_value(&state).unwrap();
            // The legacy carrier mirror an authentic old save carried; the
            // current engine no longer writes it.
            wire["pending_replacement"]["library_placement"] =
                serde_json::to_value(LibraryPosition::Top).unwrap();
            let proposed = wire["pending_replacement"]["proposed"]["ZoneChange"]
                .as_object_mut()
                .expect("paused proposal wire");
            match current {
                None => {
                    proposed.remove("library_placement");
                }
                Some(value) => {
                    proposed.insert("library_placement".into(), value);
                }
            }
            let mut restored: GameState = serde_json::from_value(wire).unwrap();
            assert_parked_position(&restored, card, expected.clone());
            let saved = serde_json::to_value(&restored).unwrap();
            assert!(saved["pending_replacement"]["proposed"]["ZoneChange"]
                .get("library_placement")
                .is_some());
            let twice: GameState = serde_json::from_value(saved.clone()).unwrap();
            assert_eq!(serde_json::to_value(twice).unwrap(), saved);
            let result =
                apply_as_current(&mut restored, GameAction::ChooseReplacement { index: 1 })
                    .unwrap();
            assert_eq!(restored.objects[&card].zone, Zone::Library);
            if let Some(position) = expected {
                let mut order = sentinels.clone();
                order.insert(
                    library_position_index(&position).unwrap_or(order.len()),
                    card,
                );
                assert_eq!(
                    restored.players[0]
                        .library
                        .iter()
                        .copied()
                        .collect::<Vec<_>>(),
                    order
                );
                assert_no_shuffle(&result.events);
            } else {
                assert!(result.events.iter().any(|event| matches!(
                    event,
                    GameEvent::PlayerPerformedAction {
                        action: crate::types::events::PlayerActionKind::ShuffledLibrary,
                        ..
                    }
                )));
            }
            assert_finished(&restored);
        }
    }

    /// Infrastructure choices only: two distinct optional redirects are present
    /// before consultation; no board mutation occurs between answers.
    #[test]
    fn canonical_placement_survives_public_repeated_choices() {
        let (mut state, card, sentinels) = library_fixture(3);
        let first = install_optional_library_redirect(&mut state);
        let second = create_object(
            &mut state,
            CardId(102),
            PlayerId(0),
            "Other synthetic redirect".into(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&second)
            .unwrap()
            .replacement_definitions
            .push(optional_zone_redirect(Zone::Library, Zone::Hand));
        move_object(
            &mut state,
            ZoneMoveRequest::effect(card, Zone::Library, first)
                .at_library_position(LibraryPosition::Bottom),
            &mut Vec::new(),
        );
        assert_parked_position(&state, card, Some(LibraryPosition::Bottom));
        let pending = state.pending_replacement.as_ref().unwrap();
        assert_eq!(pending.candidates.len(), 2);
        assert!(!pending.is_optional);
        let index = pending
            .candidates
            .iter()
            .position(|rid| rid.source == first)
            .unwrap();
        let first_id = pending.candidates[index];
        apply_as_current(&mut state, GameAction::ChooseReplacement { index }).unwrap();
        assert_eq!(
            state.pending_replacement.as_ref().unwrap().candidates,
            vec![first_id]
        );
        assert!(state.pending_replacement.as_ref().unwrap().is_optional);
        assert_parked_position(&state, card, Some(LibraryPosition::Bottom));
        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 }).unwrap();
        assert_parked_position(&state, card, Some(LibraryPosition::Bottom));
        let pending = state.pending_replacement.as_ref().unwrap();
        assert_eq!(pending.candidates.len(), 1);
        assert_eq!(pending.candidates[0].source, second);
        assert!(pending
            .proposed
            .applied_set()
            .contains(&AppliedReplacementKey::Object {
                source: first,
                index: first_id.index
            }));
        assert_eq!(state.objects[&card].zone, Zone::Graveyard);
        let result =
            apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 }).unwrap();
        let mut expected = sentinels;
        expected.push(card);
        assert_eq!(
            state.players[0].library.iter().copied().collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            result
                .events
                .iter()
                .filter(
                    |e| matches!(e, GameEvent::ZoneChanged { object_id, .. } if *object_id == card)
                )
                .count(),
            1
        );
        assert_no_shuffle(&result.events);
        assert_finished(&state);
    }

    fn totally_lost_mutate_fixture() -> (
        crate::game::scenario::GameRunner,
        ObjectId,
        ObjectId,
        ObjectId,
        Vec<ObjectId>,
    ) {
        // Verbatim AtomicCards Oracle, including the complete mutate reminder.
        const OCTOPUS: &str = "Mutate {1}{U} (If you cast this spell for its mutate cost, put it over or under target non-Human creature you own. They mutate into the creature on top plus all abilities from under it.)\nFlash\nWhenever this creature deals combat damage to a player, draw a card.";
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bears = scenario
            .add_creature(P0, "Grizzly Bears", 2, 2)
            .with_subtypes(vec!["Bear"])
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Green],
            })
            .id();
        let octopus = scenario
            .add_creature_to_hand(P0, "Sea-Dasher Octopus", 2, 2)
            .with_subtypes(vec!["Octopus"])
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            })
            .from_oracle_text_with_keywords(&["Mutate", "Flash"], OCTOPUS)
            .id();
        let lost = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Totally Lost",
                true,
                "Put target nonland permanent on top of its owner's library.",
            )
            .with_mana_cost(ManaCost::Cost {
                generic: 4,
                shards: vec![ManaCostShard::Blue],
            })
            .id();
        scenario.with_library_top(P0, &["Forest", "Island", "Mountain"]);
        scenario.with_mana_pool(
            P0,
            (0..7)
                .map(|_| ManaUnit::new(ManaType::Blue, bears, false, vec![]))
                .collect(),
        );
        let mut runner = scenario.build();
        let sentinels = runner.state().players[0].library.iter().copied().collect();
        let outcome = runner
            .cast(octopus)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .casting_variant(CastingVariant::Mutate)
            .target_object(bears)
            .resolve();
        assert!(matches!(
            outcome.final_waiting_for(),
            WaitingFor::MutateMergeChoice { .. }
        ));
        runner
            .act(GameAction::ChooseMutateMergeSide {
                side: crate::game::merge::MergeSide::Bottom,
            })
            .unwrap();
        // CR 702.140c + CR 730.2c: the legal cast merged into the original host.
        assert_eq!(
            runner.state().objects[&bears].merged_components,
            vec![bears, octopus]
        );
        assert!(!runner.state().battlefield.contains(&octopus));
        assert_finished(runner.state());
        (runner, bears, octopus, lost, sentinels)
    }

    fn assert_split_provenance(
        state: &GameState,
        events: &[GameEvent],
        survivor: ObjectIncarnationRef,
        component: ObjectIncarnationRef,
        record_start: usize,
        component_destination: Zone,
    ) {
        // CR 730.3: only one permanent leaves; the absorbed card has no separate
        // battlefield departure, in both the emitted events and stored ledger.
        for (id, origin, destination) in [
            (survivor.object_id, Some(Zone::Battlefield), Zone::Library),
            (component.object_id, None, component_destination),
        ] {
            let movements: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    GameEvent::ZoneChanged {
                        object_id,
                        from,
                        to,
                        ..
                    } if *object_id == id => Some((*from, *to)),
                    _ => None,
                })
                .collect();
            assert_eq!(movements, vec![(origin, destination)]);
            let records: Vec<_> = state
                .zone_changes_this_turn
                .iter()
                .skip(record_start)
                .filter(|record| record.object_id == id)
                .collect();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].from_zone, origin);
            assert_eq!(records[0].to_zone, destination);
        }
        // CR 400.7 + CR 730.3c: one new incarnation per component and a link to
        // the survivor's resulting object, including when destinations diverge.
        assert_eq!(
            state.objects[&survivor.object_id].incarnation,
            survivor.incarnation + 1
        );
        assert_eq!(
            state.objects[&component.object_id].incarnation,
            component.incarnation + 1
        );
        assert_eq!(
            state.objects[&component.object_id].split_from_merge_survivor,
            Some(ObjectIncarnationRef::from_object(
                &state.objects[&survivor.object_id]
            ))
        );
        assert_no_shuffle(events);
        assert_finished(state);
    }

    fn assert_component_top_set(
        state: &GameState,
        components: &[ObjectId],
        sentinels: &[ObjectId],
    ) {
        // CR 730.3a: this helper checks component membership only; callers
        // separately assert that the owner can submit a private arrangement.
        let library: Vec<_> = state.players[0].library.iter().copied().collect();
        assert_eq!(&library[components.len()..], sentinels);
        assert_eq!(
            library[..components.len()]
                .iter()
                .copied()
                .collect::<HashSet<_>>(),
            components.iter().copied().collect::<HashSet<_>>()
        );
    }

    #[test]
    fn totally_lost_places_both_mutate_components_without_extra_departure_or_shuffle() {
        let (mut runner, bears, octopus, lost, sentinels) = totally_lost_mutate_fixture();
        let survivor = ObjectIncarnationRef::from_object(&runner.state().objects[&bears]);
        let component = ObjectIncarnationRef::from_object(&runner.state().objects[&octopus]);
        let start = runner.state().zone_changes_this_turn.len();
        let outcome = runner.cast(lost).target_object(bears).resolve();
        let mut events = outcome.events().to_vec();
        // CR 730.3 + CR 730.3a: the one departing permanent gives its owner
        // two cards to arrange privately as they enter the library.
        let WaitingFor::DigRestSplitChoice {
            player,
            library_owner,
            cards,
            top_count: 2,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected private component order, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!((*player, *library_owner), (PlayerId(0), PlayerId(0)));
        let mut order = cards.clone();
        order.reverse();
        let result = runner
            .act(GameAction::SelectCards {
                cards: order.clone(),
            })
            .expect("the owner submits a nonidentity component order");
        events.extend(result.events);
        let state = runner.state();
        let library: Vec<_> = state.players[0].library.iter().copied().collect();
        assert_eq!(
            &library[..order.len()],
            order.as_slice(),
            "the submitted owner order is the final top order"
        );
        assert_component_top_set(state, &[bears, octopus], &sentinels);
        assert_split_provenance(state, &events, survivor, component, start, Zone::Library);
        assert_eq!(
            crate::game::merge::co_split_components(state, bears, &[bears]),
            vec![octopus]
        );
    }

    #[test]
    fn positioned_mutate_component_pause_preserves_applied_identity_and_split_provenance() {
        let (mut runner, bears, octopus, lost, sentinels) = totally_lost_mutate_fixture();
        let inherited_source = install_optional_library_redirect(runner.state_mut());
        let component_source = create_object(
            runner.state_mut(),
            CardId(103),
            PlayerId(0),
            "Synthetic Octopus consult".into(),
            Zone::Battlefield,
        );
        runner
            .state_mut()
            .objects
            .get_mut(&component_source)
            .unwrap()
            .replacement_definitions
            .push(
                optional_zone_redirect(Zone::Library, Zone::Exile).valid_card(TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Creature).subtype("Octopus".into()),
                )),
            );
        let survivor = ObjectIncarnationRef::from_object(&runner.state().objects[&bears]);
        let component = ObjectIncarnationRef::from_object(&runner.state().objects[&octopus]);
        let start = runner.state().zone_changes_this_turn.len();
        let outcome = runner.cast(lost).target_object(bears).resolve();
        assert_parked_position(outcome.state(), bears, Some(LibraryPosition::Top));
        let first_id = outcome
            .state()
            .pending_replacement
            .as_ref()
            .unwrap()
            .candidates[0];
        assert_eq!(first_id.source, inherited_source);
        let mut events = outcome.events().to_vec();
        *runner.state_mut() =
            serde_json::from_value(serde_json::to_value(runner.state()).unwrap()).unwrap();
        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index: 1 })
                .unwrap()
                .events,
        );
        assert_parked_position(runner.state(), octopus, Some(LibraryPosition::Top));
        let pending = runner.state().pending_replacement.as_ref().unwrap();
        assert_eq!(pending.candidates.len(), 1);
        assert_eq!(pending.candidates[0].source, component_source);
        assert!(pending
            .proposed
            .applied_set()
            .contains(&AppliedReplacementKey::Object {
                source: inherited_source,
                index: first_id.index
            }));
        assert_eq!(
            runner.state().objects[&octopus].incarnation,
            component.incarnation
        );
        check_and_restore_component_parent(runner.state_mut(), survivor);
        // The relation and its approved event are internal continuation
        // authority; neither public seat projection may expose or repair them.
        for viewer in [PlayerId(0), PlayerId(1)] {
            let projected =
                crate::game::visibility::filter_state_for_viewer(runner.state(), viewer);
            assert!(projected.active_batch_delivery().is_none());
            assert!(
                !serde_json::to_string(&projected)
                    .expect("projection serializes")
                    .contains("component_delivery_parent"),
                "the executable relation must not reach a public projection"
            );
        }
        assert!(runner
            .state()
            .active_batch_delivery()
            .and_then(|batch| batch.component_delivery_parent.as_ref())
            .is_some());
        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index: 1 })
                .unwrap()
                .events,
        );
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::DigRestSplitChoice { .. }
            ),
            "merged components must offer the owner arrangement after replacement"
        );
        if let WaitingFor::DigRestSplitChoice { cards, .. } = &runner.state().waiting_for {
            let mut order = cards.clone();
            order.reverse();
            events.extend(
                runner
                    .act(GameAction::SelectCards { cards: order })
                    .expect("the owner submits a nonidentity component order")
                    .events,
            );
        }
        assert_component_top_set(runner.state(), &[bears, octopus], &sentinels);
        assert_split_provenance(
            runner.state(),
            &events,
            survivor,
            component,
            start,
            Zone::Library,
        );
    }

    #[test]
    fn positioned_commander_component_redirect_keeps_ordinary_sibling_position() {
        // Infrastructure sibling: commander designation is fixture metadata,
        // not a claim that Sea-Dasher Octopus is a legal printed commander.
        let (mut runner, bears, octopus, lost, sentinels) = totally_lost_mutate_fixture();
        // A built-in format fixes command-zone usage by CR; use Commander so the
        // fixture's real save/restore roundtrip does not deserialize an illegal
        // Standard-plus-command-zone configuration.
        runner.state_mut().format_config = crate::types::format::FormatConfig::commander();
        runner
            .state_mut()
            .objects
            .get_mut(&octopus)
            .unwrap()
            .is_commander = true;
        let survivor = ObjectIncarnationRef::from_object(&runner.state().objects[&bears]);
        let component = ObjectIncarnationRef::from_object(&runner.state().objects[&octopus]);
        let start = runner.state().zone_changes_this_turn.len();
        let outcome = runner.cast(lost).target_object(bears).resolve();
        assert_parked_position(outcome.state(), octopus, Some(LibraryPosition::Top));
        let mut events = outcome.events().to_vec();
        check_and_restore_component_parent(runner.state_mut(), survivor);
        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index: 0 })
                .unwrap()
                .events,
        );
        assert_eq!(runner.state().objects[&octopus].zone, Zone::Command);
        assert_component_top_set(runner.state(), &[bears], &sentinels);
        assert_split_provenance(
            runner.state(),
            &events,
            survivor,
            component,
            start,
            Zone::Command,
        );
    }

    #[test]
    fn merged_component_carry_ignores_position_for_nonlibrary_destination_and_empty_merge() {
        let (mut runner, bears, octopus, _, _) = totally_lost_mutate_fixture();
        let redirect = create_object(
            runner.state_mut(),
            CardId(104),
            PlayerId(0),
            "Synthetic exile consult".into(),
            Zone::Battlefield,
        );
        runner
            .state_mut()
            .objects
            .get_mut(&redirect)
            .unwrap()
            .replacement_definitions
            .push(optional_zone_redirect(Zone::Exile, Zone::Hand));
        let applied = HashSet::from([AppliedReplacementKey::Object {
            source: ObjectId(999),
            index: 0,
        }]);
        assert!(matches!(
            crate::game::merge::move_merged_permanent_on_leave(
                runner.state_mut(),
                bears,
                Zone::Exile,
                Some(&LibraryPosition::Top),
                LibraryShuffleMode::PerObject,
                &applied,
                None,
                &mut Vec::new(),
            ),
            BatchMoveResult::NeedsChoice
        ));
        let pending = runner.state().pending_replacement.as_ref().unwrap();
        assert!(
            matches!(&pending.proposed, ProposedEvent::ZoneChange { object_id, to: Zone::Exile, .. } if [bears, octopus].contains(object_id))
        );
        assert_eq!(event_placement(&pending.proposed), None);
        assert_eq!(pending.proposed.applied_set(), &applied);

        let (mut empty, card, _) = library_fixture(1);
        let before = empty.clone();
        let mut events = Vec::new();
        for id in [card, ObjectId(u64::MAX)] {
            assert!(matches!(
                crate::game::merge::move_merged_permanent_on_leave(
                    &mut empty,
                    id,
                    Zone::Library,
                    Some(&LibraryPosition::Top),
                    LibraryShuffleMode::PerObject,
                    &HashSet::new(),
                    None,
                    &mut events,
                ),
                BatchMoveResult::Done
            ));
        }
        assert_eq!(empty, before);
        assert!(events.is_empty());
    }

    /// CR 701.24a + CR 730.3 + CR 616.1: a terminal-shuffle library delivery
    /// keeps its mode through the parked batch request and onto the proposed
    /// event a resumed delivery replays, so a merged permanent's components
    /// still share the transient position after a replacement pause.
    #[test]
    fn terminal_shuffle_mode_survives_the_parked_request_round_trip() {
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(90101),
            PlayerId(0),
            "Shuffled Card".to_string(),
            Zone::Graveyard,
        );
        for mode in [
            LibraryShuffleMode::PerObject,
            LibraryShuffleMode::TerminalShuffle,
        ] {
            let request = ZoneMoveRequest::effect(card, Zone::Library, card)
                .at_library_position(LibraryPosition::Bottom)
                .with_library_shuffle(mode);
            let parked = request.into_pending();
            assert_eq!(parked.library_shuffle, mode);
            let resumed = ZoneMoveRequest::from_pending(parked);
            assert_eq!(resumed.library_shuffle, mode);
            let delivery =
                anticipated_zone_change_delivery(&state, &resumed).expect("the card exists");
            assert!(matches!(
                delivery.expected_event,
                ProposedEvent::ZoneChange { library_shuffle, .. } if library_shuffle == mode
            ));
        }
    }

    /// Install a board-wide `Moved` replacement: "any object that would be put
    /// into a library is exiled instead" (synthetic — no such card exists in the
    /// pool today, which is why a non-exempt library placement was a guaranteed
    /// no-op before W3). The redirect's destination is the match condition; the
    /// `.execute(ChangeZone { destination: Exile })` is the lowered effect.
    fn install_library_to_exile_redirect(state: &mut GameState) -> ObjectId {
        let source = create_object(
            state,
            CardId(90001),
            PlayerId(0),
            "Library Exile Redirect".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&source).unwrap();
        obj.replacement_definitions.push(
            ReplacementDefinition::new(ReplacementEvent::Moved)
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
        source
    }

    fn optional_zone_redirect(from: Zone, to: Zone) -> ReplacementDefinition {
        ReplacementDefinition::new(ReplacementEvent::Moved)
            .mode(ReplacementMode::Optional { decline: None })
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: to,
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
            .destination_zone(from)
    }

    fn face_down_self_search(source: ObjectId, controller: PlayerId) -> ResolvedAbility {
        let mut exile_step = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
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
            vec![],
            source,
            controller,
        );
        exile_step.context.face_down_in_exile = crate::types::ability::ExileConcealment::FaceDown;
        ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                source_zones: vec![Zone::Library],
            },
            vec![],
            source,
            controller,
        )
        .sub_ability(exile_step)
    }

    #[test]
    fn face_down_exile_single_replacement_enters_battlefield_face_up_and_public() {
        let mut state = GameState::new_two_player(42);
        let redirect_source = create_object(
            &mut state,
            CardId(90100),
            PlayerId(0),
            "Exile to Battlefield Redirect".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&redirect_source)
            .unwrap()
            .replacement_definitions
            .push(optional_zone_redirect(Zone::Exile, Zone::Battlefield));

        let card = create_object(
            &mut state,
            CardId(90101),
            PlayerId(0),
            "Printed Creature".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&card).unwrap();
            obj.card_types.core_types = vec![crate::types::card_type::CoreType::Creature];
            obj.base_card_types = obj.card_types.clone();
            obj.power = Some(4);
            obj.base_power = Some(4);
            obj.toughness = Some(5);
            obj.base_toughness = Some(5);
        }

        let mut events = Vec::new();
        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(card, Zone::Exile, redirect_source).face_down_in_exile(),
            &mut events,
        );
        let ZoneMoveResult::NeedsChoice(chooser) = result else {
            panic!("expected the face-down exile redirect to park for a choice");
        };
        state.priority_player = chooser;
        let resumed = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("accept the Exile-to-Battlefield replacement");
        events.extend(resumed.events);

        let obj = state.objects.get(&card).unwrap();
        assert_eq!(obj.zone, Zone::Battlefield);
        assert!(
            !obj.face_down,
            "the replacement destination is public Battlefield"
        );
        assert_eq!(obj.name, "Printed Creature");
        assert_eq!(obj.power, Some(4));
        assert_eq!(obj.toughness, Some(5));
        assert!(obj.face_down_cause.is_none());

        let public_record = events.iter().find_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Graveyard),
                to: Zone::Battlefield,
                record,
            } if *object_id == card => Some(record),
            _ => None,
        });
        assert!(
            public_record.is_some(),
            "the settled replacement must emit a public event"
        );
        assert!(public_record.is_some_and(|record| {
            record
                .trigger_source_context
                .as_ref()
                .is_none_or(|context| !context.face_down)
        }));
        let opponent_view =
            crate::game::visibility::filter_events_for_viewer(&events, &state, PlayerId(1));
        assert!(opponent_view.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Graveyard),
                to: Zone::Battlefield,
                ..
            } if *object_id == card
        )));
    }

    #[test]
    fn face_down_exile_chained_away_and_back_keeps_exact_hidden_authority() {
        let mut state = GameState::new_two_player(42);
        let first_redirect = create_object(
            &mut state,
            CardId(90110),
            PlayerId(0),
            "Exile to Graveyard Redirect".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&first_redirect)
            .unwrap()
            .replacement_definitions
            .push(optional_zone_redirect(Zone::Exile, Zone::Graveyard));
        let second_redirect = create_object(
            &mut state,
            CardId(90111),
            PlayerId(0),
            "Graveyard to Exile Redirect".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&second_redirect)
            .unwrap()
            .replacement_definitions
            .push(optional_zone_redirect(Zone::Graveyard, Zone::Exile));
        let card = create_object(
            &mut state,
            CardId(90112),
            PlayerId(0),
            "Hidden Away And Back".to_string(),
            Zone::Library,
        );

        let search = face_down_self_search(first_redirect, PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &search, &mut events, 0).unwrap();
        let selection = apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards { cards: vec![card] },
        )
        .unwrap();
        events.extend(selection.events);

        let first_chooser = match &state.waiting_for {
            WaitingFor::ReplacementChoice { player, .. } => *player,
            other => panic!("expected first replacement choice, got {other:?}"),
        };
        state.priority_player = first_chooser;
        let first_resume = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("accept Exile-to-Graveyard replacement");
        events.extend(first_resume.events);

        let second_chooser = match &state.waiting_for {
            WaitingFor::ReplacementChoice { player, .. } => *player,
            other => panic!("expected second replacement choice, got {other:?}"),
        };
        state.priority_player = second_chooser;
        let second_resume =
            apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
                .expect("accept Graveyard-to-Exile replacement");
        events.extend(second_resume.events);

        assert_eq!(state.objects[&card].zone, Zone::Exile);
        assert!(state.objects[&card].face_down);
        let hidden_record = events.iter().find_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Exile,
                record,
            } if *object_id == card => Some(record),
            _ => None,
        });
        assert!(
            hidden_record.is_some(),
            "the final Exile event must be recorded"
        );
        assert!(hidden_record.is_some_and(|record| {
            record
                .trigger_source_context
                .as_ref()
                .is_some_and(|context| context.face_down)
        }));

        let authorized =
            crate::game::visibility::filter_events_for_viewer(&events, &state, PlayerId(0));
        let unauthorized =
            crate::game::visibility::filter_events_for_viewer(&events, &state, PlayerId(1));
        assert!(authorized.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Exile,
                ..
            } if *object_id == card
        )));
        assert!(!unauthorized.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Exile,
                ..
            } if *object_id == card
        )));
        assert!(!unauthorized
            .iter()
            .any(|event| matches!(event, GameEvent::HiddenSearchViewed { .. })));
    }

    #[test]
    fn face_down_exile_chained_battlefield_replacements_preserve_printed_face() {
        let mut state = GameState::new_two_player(42);
        let first_redirect = create_object(
            &mut state,
            CardId(90120),
            PlayerId(0),
            "Exile to Battlefield Redirect".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&first_redirect)
            .unwrap()
            .replacement_definitions
            .push(optional_zone_redirect(Zone::Exile, Zone::Battlefield));
        let second_redirect = create_object(
            &mut state,
            CardId(90121),
            PlayerId(0),
            "Battlefield Replacement".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&second_redirect)
            .unwrap()
            .replacement_definitions
            .push(optional_zone_redirect(Zone::Battlefield, Zone::Battlefield));
        let card = create_object(
            &mut state,
            CardId(90122),
            PlayerId(0),
            "Printed Battlefield Creature".to_string(),
            Zone::Library,
        );
        {
            let obj = state.objects.get_mut(&card).unwrap();
            obj.card_types.core_types = vec![crate::types::card_type::CoreType::Creature];
            obj.base_card_types = obj.card_types.clone();
            obj.power = Some(6);
            obj.base_power = Some(6);
            obj.toughness = Some(7);
            obj.base_toughness = Some(7);
        }

        let search = face_down_self_search(first_redirect, PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &search, &mut events, 0).unwrap();
        let selection = apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards { cards: vec![card] },
        )
        .unwrap();
        events.extend(selection.events);

        for _ in 0..2 {
            let chooser = match &state.waiting_for {
                WaitingFor::ReplacementChoice { player, .. } => *player,
                other => panic!("expected chained replacement choice, got {other:?}"),
            };
            state.priority_player = chooser;
            let resumed = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
                .expect("accept chained Battlefield replacement");
            events.extend(resumed.events);
        }

        let obj = state.objects.get(&card).unwrap();
        assert_eq!(obj.zone, Zone::Battlefield);
        assert!(!obj.face_down);
        assert!(obj.face_down_cause.is_none());
        assert_eq!(obj.name, "Printed Battlefield Creature");
        assert_eq!(obj.power, Some(6));
        assert_eq!(obj.toughness, Some(7));
        let public_record = events.iter().find_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Battlefield,
                record,
            } if *object_id == card => Some(record),
            _ => None,
        });
        assert!(public_record.is_some());
        assert!(public_record.is_some_and(|record| {
            record
                .trigger_source_context
                .as_ref()
                .is_none_or(|context| !context.face_down)
        }));
        let opponent_view =
            crate::game::visibility::filter_events_for_viewer(&events, &state, PlayerId(1));
        assert!(opponent_view.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Battlefield,
                ..
            } if *object_id == card
        )));
        assert!(!opponent_view
            .iter()
            .any(|event| matches!(event, GameEvent::HiddenSearchViewed { .. })));
    }

    /// W3 (CR 614.6): a NON-EXEMPT library placement now runs the replacement
    /// consult. Before W3 the placement arm skipped `replace_event` and delivered
    /// straight to the library index, so the redirect below was silently dropped
    /// and the card landed in the library. With the consult running, the
    /// board-wide "put into library → exile instead" redirect fires and the card
    /// lands in EXILE — the discriminating behavior change.
    #[test]
    fn library_placement_consults_moved_redirect() {
        let mut state = GameState::new_two_player(42);
        let redirect_source = install_library_to_exile_redirect(&mut state);
        let card = create_object(
            &mut state,
            CardId(90002),
            PlayerId(0),
            "Redirected Card".to_string(),
            Zone::Graveyard,
        );

        let mut events = Vec::new();
        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(card, Zone::Library, redirect_source)
                .at_library_position(LibraryPosition::Top),
            &mut events,
        );

        assert!(matches!(result, ZoneMoveResult::Done));
        // The redirect sent the card to exile instead of the library.
        assert_eq!(state.objects[&card].zone, Zone::Exile);
        assert!(!state.players[0].library.contains(&card));
    }

    /// W3 (CR 701.24a): a NON-EXEMPT library placement with no redirect places the
    /// object at the requested index and does NOT shuffle the library — a placement
    /// instruction is not a shuffle instruction (CR 701.24a defines shuffling).
    /// Seeds a deterministic three-card library and asserts the placed card lands
    /// on top with the existing order preserved AND that no shuffle event fired
    /// (so a seed-identity permutation cannot false-pass).
    #[test]
    fn library_placement_does_not_shuffle() {
        let mut state = GameState::new_two_player(42);
        let a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            Zone::Library,
        );
        let b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "B".to_string(),
            Zone::Library,
        );
        let c = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "C".to_string(),
            Zone::Library,
        );
        // Deterministic order: [A, B, C] (index 0 = top).
        state.players[0].library = crate::im::vector![a, b, c];

        let placed = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Placed".to_string(),
            Zone::Graveyard,
        );
        let mover = create_object(
            &mut state,
            CardId(5),
            PlayerId(0),
            "Mover".to_string(),
            Zone::Battlefield,
        );

        let mut events = Vec::new();
        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(placed, Zone::Library, mover)
                .at_library_position(LibraryPosition::Top),
            &mut events,
        );

        assert!(matches!(result, ZoneMoveResult::Done));
        // Placed on top; the existing order is untouched (no shuffle).
        assert_eq!(
            state.players[0].library.iter().copied().collect::<Vec<_>>(),
            vec![placed, a, b, c]
        );
        // CR 701.24a robustness: assert no shuffle event fired. The order check
        // above could false-pass under a seed-identity permutation; the absence of
        // a `ShuffledLibrary` event proves the placement suppressed the tail's
        // auto-shuffle convention rather than a shuffle merely landing on the same
        // order.
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::PlayerPerformedAction {
                    action: crate::types::events::PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )),
            "a placement must not emit a shuffle event (CR 701.24a: a placement is not a shuffle)"
        );
    }

    #[test]
    fn library_card_into_its_own_library_moves_only_with_a_placement() {
        let mut state = GameState::new_two_player(42);
        let [a, b, c] = [1, 2, 3].map(|n| {
            create_object(
                &mut state,
                CardId(n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Library,
            )
        });
        state.players[0].library = crate::im::vector![a, b, c];
        let mover = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Mover".to_string(),
            Zone::Battlefield,
        );
        let library =
            |state: &GameState| state.players[0].library.iter().copied().collect::<Vec<_>>();

        let mut events = Vec::new();
        move_object(
            &mut state,
            ZoneMoveRequest::effect(b, Zone::Library, mover),
            &mut events,
        );
        assert_eq!(library(&state), vec![a, b, c]);
        assert!(events.is_empty(), "{events:?}");

        move_object(
            &mut state,
            ZoneMoveRequest::effect(c, Zone::Library, mover)
                .at_library_position(LibraryPosition::Top),
            &mut events,
        );
        assert_eq!(library(&state), vec![c, a, b]);
        assert!(
            events.is_empty(),
            "same-library reorder emits no zone change"
        );
    }

    /// F1 (CR 701.24a): a library placement whose replacement consult PARKS on a
    /// player choice must survive the park/resume round-trip — the resumed
    /// delivery must place the object at the requested index, NOT let the tail
    /// auto-shuffle the position away.
    ///
    /// Synthetic, because no pool `Moved` def targets the library, so a placement
    /// consult never reaches a real choice today. Install an OPTIONAL library →
    /// exile redirect: the optional accept/decline prompt forces `move_object` to
    /// park (`NeedsChoice`); DECLINING (index 1) leaves the event as the original
    /// plain library `ZoneChange`, so the resume delivers it to the library — and
    /// must honor the parked `LibraryPosition::Top`. Before the placement was
    /// threaded onto `PendingReplacement`, the resume hardcoded
    /// `library_placement: None` and the tail shuffled the library, randomizing
    /// the requested position.
    #[test]
    fn library_placement_parked_resume_honors_position() {
        let mut state = GameState::new_two_player(42);
        let a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            Zone::Library,
        );
        let b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "B".to_string(),
            Zone::Library,
        );
        // Deterministic order [A, B] (index 0 = top).
        state.players[0].library = crate::im::vector![a, b];

        // Optional library→exile redirect (parks for the accept/decline choice).
        let redirect_source = create_object(
            &mut state,
            CardId(90003),
            PlayerId(0),
            "Optional Library Redirect".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&redirect_source)
            .unwrap()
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

        let placed = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Placed".to_string(),
            Zone::Graveyard,
        );

        let mut events = Vec::new();
        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(placed, Zone::Library, redirect_source)
                .at_library_position(LibraryPosition::Top),
            &mut events,
        );

        // The optional redirect parked the placement on a player choice.
        let ZoneMoveResult::NeedsChoice(chooser) = result else {
            panic!("expected the optional redirect to park, got a non-pausing result");
        };
        assert_parked_position(&state, placed, Some(LibraryPosition::Top));
        assert_eq!(state.objects[&placed].zone, Zone::Graveyard);
        assert!(
            state.pending_replacement.is_some(),
            "the parked record must carry the placement for the resume to thread back"
        );
        assert_eq!(
            state
                .pending_replacement
                .as_ref()
                .and_then(|p| event_placement(&p.proposed)),
            Some(LibraryPosition::Top),
            "the parked record must stash the requested library placement"
        );

        // DECLINE the redirect (index 1) — the event resolves as the original
        // plain library ZoneChange, so the resume delivers to the library.
        state.priority_player = chooser;
        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("resume replacement choice");

        // Placed at the requested top index; the existing order is preserved.
        assert_eq!(state.objects[&placed].zone, Zone::Library);
        assert_eq!(
            state.players[0].library.iter().copied().collect::<Vec<_>>(),
            vec![placed, a, b],
            "the resumed delivery must honor LibraryPosition::Top, not shuffle the position away"
        );
        assert_finished(&state);
    }

    /// First wire key occurrence, depth-first across objects and arrays.
    fn find_key<'a>(node: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
        match node {
            serde_json::Value::Object(object) => object
                .get(key)
                .or_else(|| object.values().find_map(|value| find_key(value, key))),
            serde_json::Value::Array(items) => items.iter().find_map(|value| find_key(value, key)),
            _ => None,
        }
    }

    /// Mutable counterpart of [`find_key`].
    fn find_key_mut<'a>(
        node: &'a mut serde_json::Value,
        key: &str,
    ) -> Option<&'a mut serde_json::Value> {
        match node {
            serde_json::Value::Object(object) => {
                if object.contains_key(key) {
                    return object.get_mut(key);
                }
                object
                    .values_mut()
                    .find_map(|value| find_key_mut(value, key))
            }
            serde_json::Value::Array(items) => {
                items.iter_mut().find_map(|value| find_key_mut(value, key))
            }
            _ => None,
        }
    }

    /// F-B fixture: a two-member positioned batch whose first move parks on an
    /// optional Library→Exile redirect. Returns the untouched library sentinels
    /// so callers can assert the final bottom order.
    fn positioned_batch_fixture() -> (GameState, ObjectId, ObjectId, Vec<ObjectId>) {
        use crate::types::ability::ReplacementMode;

        let mut state = GameState::new_two_player(42);
        let a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            Zone::Library,
        );
        let b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "B".to_string(),
            Zone::Library,
        );
        state.players[0].library = crate::im::vector![a, b];

        let redirect_source = create_object(
            &mut state,
            CardId(90006),
            PlayerId(0),
            "Optional Library Redirect".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&redirect_source)
            .unwrap()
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

        let first = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "First".to_string(),
            Zone::Graveyard,
        );
        let second = create_object(
            &mut state,
            CardId(5),
            PlayerId(0),
            "Second".to_string(),
            Zone::Graveyard,
        );
        (state, first, second, vec![a, b])
    }

    /// F-B (CR 616.1 + CR 701.24a): a batch tail must preserve explicit library
    /// placement across a pause. The first card parks on an optional
    /// Library→Exile redirect; the undelivered tail is stashed in
    /// `PendingBatchDeliveries`. Declining the first redirect drains the tail,
    /// which parks again on the second card. Both the stashed tail and the second
    /// parked replacement must carry `LibraryPosition::Bottom`; otherwise the
    /// second final delivery becomes a plain Library move and auto-shuffles.
    ///
    /// Since the live scheduler (CR 616.1 + CR 101.4) the sweep consults both
    /// cards before any prompt: P0 first orders the two held decisions, and the
    /// stashed tail is the second card's held decision rather than an
    /// unconsulted request, so the tail's placement is read from that decision.
    #[test]
    fn batch_library_placement_tail_survives_pause() {
        let (mut state, first, second, sentinels) = positioned_batch_fixture();
        let reqs = vec![
            ZoneMoveRequest::effect(first, Zone::Library, first)
                .at_library_position(LibraryPosition::Bottom),
            ZoneMoveRequest::effect(second, Zone::Library, second)
                .at_library_position(LibraryPosition::Bottom),
        ];

        let mut events = Vec::new();
        assert!(matches!(
            move_objects_simultaneously(&mut state, reqs, &mut events),
            SimultaneousMoveResult::NeedsChoice(owner)
                if state.active_batch_delivery().is_some_and(|pending|
                    pending.logical_zone_change_group.logical_group_id == owner.0.group())
        ));
        // CR 101.4c + CR 616.1: the staged sweep consulted both cards before
        // any prompt, so P0 holds both decisions and first chooses which to
        // make; announcement order keeps the original sequence.
        assert_eq!(
            state.waiting_for,
            WaitingFor::ReplacementDecisionOrder {
                player: PlayerId(0),
                objects: vec![first, second],
            }
        );
        apply_as_current(&mut state, GameAction::SelectCards { cards: vec![first] })
            .expect("P0 makes the first card's decision first");
        assert_parked_position(&state, first, Some(LibraryPosition::Bottom));
        // The undelivered tail is the second card. It was consulted in the
        // sweep, so it is no longer an unconsulted request: it holds its own
        // parked decision, which must keep bottom placement.
        assert_eq!(
            state
                .active_batch_delivery()
                .and_then(|pending| pending.staged.as_ref())
                .and_then(|staged| staged
                    .members
                    .iter()
                    .find(|member| member.identity.object_id == second))
                .and_then(|member| member.held_decision.as_ref())
                .map(|decision| event_placement(&decision.pending.proposed)),
            Some(Some(LibraryPosition::Bottom)),
            "the first park must stash the undelivered tail"
        );
        assert_eq!(
            state
                .active_batch_delivery()
                .and_then(|pending| pending.library_placement.clone()),
            Some(LibraryPosition::Bottom),
            "the stashed tail must preserve bottom placement"
        );
        let logical_group_id = state
            .active_batch_delivery()
            .expect("the first paused member retains a batch owner")
            .logical_zone_change_group
            .logical_group_id;

        let first_resume = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("decline first optional redirect");
        assert_parked_position(&state, second, Some(LibraryPosition::Bottom));
        let final_member_pause = state
            .active_batch_delivery()
            .expect("a pause on the final member still retains the batch owner");
        assert_eq!(
            final_member_pause
                .logical_zone_change_group
                .logical_group_id,
            logical_group_id,
            "a re-park must carry the original logical group rather than a tail-only owner"
        );
        assert!(
            final_member_pause.remaining.is_empty() && final_member_pause.paused_current.is_some(),
            "the final paused member retains an owner even with no undelivered tail"
        );
        assert_eq!(
            state
                .pending_replacement
                .as_ref()
                .and_then(|pending| event_placement(&pending.proposed)),
            Some(LibraryPosition::Bottom),
            "the second card's re-parked replacement must preserve bottom placement"
        );

        let second_resume =
            apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
                .expect("decline second optional redirect");
        assert!(
            !second_resume.events.iter().any(|event| matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    action: crate::types::events::PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )),
            "explicit bottom placement must not become an auto-shuffled library move"
        );
        assert_eq!(
            state.players[0].library.iter().copied().collect::<Vec<_>>(),
            sentinels
                .iter()
                .copied()
                .chain([first, second])
                .collect::<Vec<_>>(),
            "both declined batch moves must land on the bottom in request order"
        );
        for card in [first, second] {
            assert_eq!(first_resume.events.iter().chain(&second_resume.events)
                .filter(|event| matches!(event, GameEvent::ZoneChanged { object_id, .. } if *object_id == card)).count(), 1);
        }
        assert_finished(&state);
    }

    /// CR 616.1 + save compatibility: an authentic old positioned batch save
    /// loses the canonical placement from the replacement proposal, its pinned
    /// boundary (when present) and the exact paused owner's expected event. All
    /// three copies must be normalized from the effective boundary before typed
    /// decoding, for raw, trusted and versioned ingress, and the resumed public
    /// choices must still place both members exactly once.
    #[test]
    fn legacy_positioned_batch_migration_normalizes_every_exact_owner_copy() {
        fn strip_event_placement(event: &mut serde_json::Value) {
            if let Some(zone) = event
                .get_mut("ZoneChange")
                .and_then(serde_json::Value::as_object_mut)
            {
                zone.remove("library_placement");
            }
        }

        fn strip_wire_placement(node: &mut serde_json::Value) {
            match node {
                serde_json::Value::Array(items) => {
                    items.iter_mut().for_each(strip_wire_placement);
                }
                serde_json::Value::Object(object) => {
                    for key in ["pending_replacement", "pending_entry", "outer_replacement"] {
                        if let Some(carrier) = object
                            .get_mut(key)
                            .and_then(serde_json::Value::as_object_mut)
                        {
                            if let Some(proposed) = carrier.get_mut("proposed") {
                                strip_event_placement(proposed);
                            }
                            if let Some(boundary) = carrier.get_mut("delivery_boundary") {
                                strip_event_placement(boundary);
                            }
                            // An authentic old save carried the placement on the
                            // carrier itself; the current engine no longer writes it.
                            carrier.insert(
                                "library_placement".into(),
                                serde_json::json!({"type": "Bottom"}),
                            );
                        }
                    }
                    if let Some(expected) = object
                        .get_mut("paused_current")
                        .and_then(|paused| paused.get_mut("expected_event"))
                    {
                        strip_event_placement(expected);
                    }
                    for child in object.values_mut() {
                        strip_wire_placement(child);
                    }
                }
                _ => {}
            }
        }

        let bottom = serde_json::json!({"type": "Bottom"});
        let (mut state, first, second, sentinels) = positioned_batch_fixture();
        let reqs = vec![
            ZoneMoveRequest::effect(first, Zone::Library, first)
                .at_library_position(LibraryPosition::Bottom),
            ZoneMoveRequest::effect(second, Zone::Library, second)
                .at_library_position(LibraryPosition::Bottom),
        ];
        let mut parked_events = Vec::new();
        assert!(matches!(
            move_objects_simultaneously(&mut state, reqs, &mut parked_events),
            SimultaneousMoveResult::NeedsChoice(_)
        ));
        // CR 101.4c + CR 616.1: the staged sweep consulted both cards, so P0
        // first orders its two held decisions. The save is taken once the
        // first card's decision is published, which is the pause whose three
        // placement copies an old writer omitted. The second card's held
        // decision is a current-format field that carries its own placement.
        assert_eq!(
            state.waiting_for,
            WaitingFor::ReplacementDecisionOrder {
                player: PlayerId(0),
                objects: vec![first, second],
            }
        );
        apply_as_current(&mut state, GameAction::SelectCards { cards: vec![first] })
            .expect("P0 makes the first card's decision first");
        assert_parked_position(&state, first, Some(LibraryPosition::Bottom));

        let raw = serde_json::to_value(&state).expect("positioned batch serializes");
        let trusted = serde_json::to_value(PersistedGameState::capture(state.clone()))
            .expect("trusted positioned batch serializes");
        let versioned = serde_json::to_value(ResolutionStateWire::from_game_state(state.clone()))
            .expect("versioned positioned batch serializes");

        for (ingress, wire) in [("raw", raw), ("trusted", trusted), ("versioned", versioned)] {
            let mut wire = wire;
            strip_wire_placement(&mut wire);
            let carrier = find_key(&wire, "pending_replacement")
                .and_then(serde_json::Value::as_object)
                .expect("the authentic pause retains its replacement carrier");
            assert!(carrier["proposed"]["ZoneChange"]
                .get("library_placement")
                .is_none());
            let owner = find_key(&wire, "paused_current")
                .and_then(serde_json::Value::as_object)
                .expect("the authentic pause retains its exact owner");
            assert!(owner["expected_event"]["ZoneChange"]
                .get("library_placement")
                .is_none());

            let mut restored = match ingress {
                "raw" => serde_json::from_value::<GameState>(wire)
                    .expect("legacy raw positioned batch restores"),
                "trusted" => serde_json::from_value::<PersistedGameState>(wire)
                    .expect("legacy trusted positioned batch restores")
                    .into_game_state()
                    .expect("legacy trusted positioned batch materializes"),
                _ => serde_json::from_value::<ResolutionStateWire>(wire)
                    .expect("legacy versioned positioned batch restores")
                    .into_game_state(),
            };
            assert_parked_position(&restored, first, Some(LibraryPosition::Bottom));

            let rewritten = serde_json::to_value(&restored).expect("restored pause serializes");
            let carrier = find_key(&rewritten, "pending_replacement")
                .and_then(serde_json::Value::as_object)
                .expect("restored pause retains its replacement carrier");
            assert_eq!(
                carrier["proposed"]["ZoneChange"]["library_placement"], bottom,
                "{ingress}: the proposal imports the boundary placement"
            );
            let owner = find_key(&rewritten, "paused_current")
                .and_then(serde_json::Value::as_object)
                .expect("restored pause retains its exact owner");
            assert_eq!(
                owner["expected_event"]["ZoneChange"]["library_placement"], bottom,
                "{ingress}: the exact owner copy imports the same placement"
            );

            let mut resumed_events = Vec::new();
            resumed_events.extend(
                apply_as_current(&mut restored, GameAction::ChooseReplacement { index: 1 })
                    .expect("decline the first legacy-resumed redirect")
                    .events,
            );
            assert_parked_position(&restored, second, Some(LibraryPosition::Bottom));
            resumed_events.extend(
                apply_as_current(&mut restored, GameAction::ChooseReplacement { index: 1 })
                    .expect("decline the second legacy-resumed redirect")
                    .events,
            );
            assert_eq!(
                restored.players[0]
                    .library
                    .iter()
                    .copied()
                    .collect::<Vec<_>>(),
                sentinels
                    .iter()
                    .copied()
                    .chain([first, second])
                    .collect::<Vec<_>>(),
                "{ingress}: both restored members land on the bottom in request order"
            );
            for card in [first, second] {
                assert_eq!(
                    resumed_events
                        .iter()
                        .filter(|event| matches!(event, GameEvent::ZoneChanged { object_id, .. } if *object_id == card))
                        .count(),
                    1,
                    "{ingress}: each original member has one terminal occurrence"
                );
            }
            assert_no_shuffle(&resumed_events);
            assert_finished(&restored);
        }
    }

    /// CR 616.1 (parked replacement choice) + save compatibility: an explicit
    /// current placement is authoritative over the legacy carrier mirror, and the
    /// exact owner copy is filled from the boundary the proposal itself records,
    /// not from that mirror.
    #[test]
    fn legacy_positioned_batch_current_placement_wins_over_mirror() {
        let (state, first, _, _) = positioned_batch_fixture();
        // Build the pause from the same production route, then inspect its
        // carrier without mutating the proposal's explicit Bottom.
        let mut parked = state;
        let mut events = Vec::new();
        assert!(matches!(
            move_objects_simultaneously(
                &mut parked,
                vec![ZoneMoveRequest::effect(first, Zone::Library, first)
                    .at_library_position(LibraryPosition::Bottom)],
                &mut events
            ),
            SimultaneousMoveResult::NeedsChoice(_)
        ));
        let mut wire = serde_json::to_value(&parked).expect("positioned pause serializes");
        let top = serde_json::json!({"type": "Top"});
        let bottom = serde_json::json!({"type": "Bottom"});
        let carrier = find_key_mut(&mut wire, "pending_replacement")
            .and_then(serde_json::Value::as_object_mut)
            .expect("the pause retains its replacement carrier");
        assert_eq!(
            carrier["proposed"]["ZoneChange"]["library_placement"],
            bottom
        );
        carrier.insert("library_placement".into(), top.clone());
        let owner = find_key_mut(&mut wire, "paused_current")
            .and_then(serde_json::Value::as_object_mut)
            .expect("the pause retains its exact owner");
        owner["expected_event"]["ZoneChange"]
            .as_object_mut()
            .expect("owner expected event is a ZoneChange")
            .remove("library_placement");

        let restored: GameState =
            serde_json::from_value(wire).expect("mirror is not authoritative");
        assert_parked_position(&restored, first, Some(LibraryPosition::Bottom));
        let rewritten = serde_json::to_value(&restored).expect("restored pause serializes");
        let carrier = find_key(&rewritten, "pending_replacement").expect("carrier");
        assert!(
            carrier.get("library_placement").is_none(),
            "the typed carrier no longer holds the legacy mirror, so it is not re-encoded"
        );
        assert_eq!(
            carrier["proposed"]["ZoneChange"]["library_placement"], bottom,
            "the explicit proposal value survives"
        );
        let owner = find_key(&rewritten, "paused_current").expect("owner");
        assert_eq!(
            owner["expected_event"]["ZoneChange"]["library_placement"], bottom,
            "an absent owner copy follows the boundary's explicit value, not the mirror"
        );
    }

    /// CR 616.1 (parked replacement choice) + save compatibility: one identified
    /// owner cannot be normalized from two different exact copies; the save
    /// boundary rejects instead of silently choosing.
    #[test]
    fn legacy_positioned_batch_rejects_conflicting_owner_copies() {
        let (state, first, _, _) = positioned_batch_fixture();
        let mut parked = state;
        let mut events = Vec::new();
        assert!(matches!(
            move_objects_simultaneously(
                &mut parked,
                vec![ZoneMoveRequest::effect(first, Zone::Library, first)
                    .at_library_position(LibraryPosition::Bottom)],
                &mut events
            ),
            SimultaneousMoveResult::NeedsChoice(_)
        ));
        let mut wire = serde_json::to_value(&parked).expect("positioned pause serializes");
        {
            let carrier = find_key_mut(&mut wire, "pending_replacement")
                .and_then(serde_json::Value::as_object_mut)
                .expect("the pause retains its replacement carrier");
            carrier["proposed"]["ZoneChange"]
                .as_object_mut()
                .expect("proposal is a ZoneChange")
                .remove("library_placement");
            carrier.insert(
                "library_placement".into(),
                serde_json::json!({"type": "Bottom"}),
            );
        }
        {
            let owner = find_key_mut(&mut wire, "paused_current")
                .and_then(serde_json::Value::as_object_mut)
                .expect("the pause retains its exact owner");
            owner["expected_event"]["ZoneChange"]
                .as_object_mut()
                .expect("owner expected event is a ZoneChange")
                .remove("library_placement");
        }
        // A second exact carrier copy identifies the same owner but carries a
        // different legacy mirror, so the missing owner key is ambiguous.
        let mut other = find_key(&wire, "pending_replacement")
            .expect("the pause retains its replacement carrier")
            .clone();
        other["library_placement"] = serde_json::json!({"type": "Top"});
        wire["pending_entry"] = other;
        assert!(
            serde_json::from_value::<GameState>(wire).is_err(),
            "two exact owner copies with different placements must be rejected"
        );
    }

    /// CR 616.1 + save compatibility: a real pinned delivery boundary can be
    /// older than a redirected proposal. The migration follows the boundary copy
    /// and never transplants the proposal's new destination or placement onto it.
    #[test]
    fn legacy_positioned_batch_pinned_boundary_survives_redirected_proposal() {
        let (state, first, _, _) = positioned_batch_fixture();
        let mut parked = state;
        let mut events = Vec::new();
        assert!(matches!(
            move_objects_simultaneously(
                &mut parked,
                vec![ZoneMoveRequest::effect(first, Zone::Library, first)
                    .at_library_position(LibraryPosition::Bottom)],
                &mut events
            ),
            SimultaneousMoveResult::NeedsChoice(_)
        ));
        parked
            .pending_replacement
            .as_mut()
            .expect("authentic positioned pause")
            .pin_delivery_boundary();
        let pinned = parked
            .pending_replacement
            .as_ref()
            .expect("authentic positioned pause")
            .delivery_boundary_event()
            .clone();
        assert!(
            matches!(
                &pinned,
                ProposedEvent::ZoneChange {
                    to: Zone::Library,
                    library_placement: Some(placement),
                    ..
                } if **placement == LibraryPosition::Bottom
            ),
            "the production pin retains the original positioned boundary"
        );

        let bottom = serde_json::json!({"type": "Bottom"});
        let mut wire = serde_json::to_value(&parked).expect("positioned pause serializes");
        // A redirect applied after the pin leaves the proposal at a different
        // destination, while the owner still parked on the original boundary.
        {
            let carrier = find_key_mut(&mut wire, "pending_replacement")
                .and_then(serde_json::Value::as_object_mut)
                .expect("the pause retains its replacement carrier");
            carrier["proposed"]["ZoneChange"]["to"] = serde_json::json!("Exile");
            carrier["proposed"]["ZoneChange"]
                .as_object_mut()
                .expect("proposal is a ZoneChange")
                .remove("library_placement");
            carrier["delivery_boundary"]["ZoneChange"]
                .as_object_mut()
                .expect("the pinned boundary is a ZoneChange")
                .remove("library_placement");
            // The authentic old save carried the mirror on the carrier.
            carrier.insert("library_placement".into(), bottom.clone());
        }
        {
            let owner = find_key_mut(&mut wire, "paused_current")
                .and_then(serde_json::Value::as_object_mut)
                .expect("the pause retains its exact owner");
            owner["expected_event"]["ZoneChange"]
                .as_object_mut()
                .expect("owner expected event is a ZoneChange")
                .remove("library_placement");
        }
        let carrier = find_key(&wire, "pending_replacement").expect("carrier");
        assert_ne!(
            carrier["proposed"], carrier["delivery_boundary"],
            "the legacy shape has a redirected proposal older than its pinned boundary"
        );

        let restored: GameState =
            serde_json::from_value(wire).expect("pinned-boundary save restores");
        let pending = restored
            .pending_replacement
            .as_ref()
            .expect("pause restores");
        assert!(matches!(
            &pending.proposed,
            ProposedEvent::ZoneChange {
                to: Zone::Exile,
                library_placement: None,
                ..
            }
        ));
        assert_eq!(
            pending.delivery_boundary_event(),
            &pinned,
            "the typed pinned boundary is unchanged by normalization"
        );

        let rewritten = serde_json::to_value(&restored).expect("restored pause serializes");
        let carrier = find_key(&rewritten, "pending_replacement").expect("carrier");
        assert_eq!(
            carrier["proposed"]["ZoneChange"]["library_placement"],
            serde_json::Value::Null,
            "the exiling proposal keeps an explicit null placement"
        );
        assert_eq!(
            carrier["delivery_boundary"]["ZoneChange"]["library_placement"], bottom,
            "the older library boundary imports the mirror placement"
        );
        let owner = find_key(&rewritten, "paused_current").expect("owner");
        assert_eq!(
            owner["expected_event"]["ZoneChange"]["library_placement"], bottom,
            "the exact owner copy follows the pinned boundary, not the proposal"
        );

        let again: GameState =
            serde_json::from_value(serde_json::to_value(&restored).expect("state serializes"))
                .expect("pinned-boundary save restores idempotently");
        assert_eq!(again, restored);
    }

    /// CR 616.1 + CR 701.24a + save compatibility: a v1 resolution wire parks its
    /// batch delivery owner under the top-level `pending_batch_deliveries` key,
    /// not in a typed frame. Only the v1 reader names that root, so it must pass
    /// it to the library-placement migration; otherwise the owner copy of the
    /// positioned boundary is never associated and loses its `Bottom` placement.
    #[test]
    fn legacy_v1_batch_delivery_owner_imports_library_placement() {
        let (mut parked, first, _, _) = positioned_batch_fixture();
        let mut events = Vec::new();
        assert!(matches!(
            move_objects_simultaneously(
                &mut parked,
                vec![ZoneMoveRequest::effect(first, Zone::Library, first)
                    .at_library_position(LibraryPosition::Bottom)],
                &mut events
            ),
            SimultaneousMoveResult::NeedsChoice(_)
        ));

        // Reshape the authentic parked state into a v1 wire: the delivery owner
        // moves from its typed frame to the legacy root key.
        let pending = parked
            .active_batch_delivery()
            .cloned()
            .expect("authentic positioned pause parks a batch delivery owner");
        let mut wire = serde_json::to_value(&parked).expect("positioned pause serializes");
        {
            let object = wire.as_object_mut().expect("state serializes as an object");
            object.remove("resolution_stack");
            object.insert(
                "pending_batch_deliveries".to_string(),
                serde_json::to_value(&pending).expect("batch delivery owner serializes"),
            );
            object.insert(
                "resolution_state_version".to_string(),
                serde_json::Value::from(1),
            );
        }
        // The legacy event copies carry no placement; only the carrier mirror
        // retains `Bottom`.
        {
            let carrier = find_key_mut(&mut wire, "pending_replacement")
                .and_then(serde_json::Value::as_object_mut)
                .expect("the pause retains its replacement carrier");
            carrier["proposed"]["ZoneChange"]
                .as_object_mut()
                .expect("proposal is a ZoneChange")
                .remove("library_placement");
            carrier.insert(
                "library_placement".into(),
                serde_json::json!({"type": "Bottom"}),
            );
        }
        let owner = wire["pending_batch_deliveries"]["paused_current"]
            .as_object_mut()
            .expect("the v1 delivery owner retains its paused member");
        owner["expected_event"]["ZoneChange"]
            .as_object_mut()
            .expect("owner expected event is a ZoneChange")
            .remove("library_placement");
        // Reach guard: the owner copy really is placement-less going in, so a
        // `Bottom` coming out can only be the migration's import.
        assert!(
            wire["pending_batch_deliveries"]["paused_current"]["expected_event"]["ZoneChange"]
                .get("library_placement")
                .is_none()
        );

        let restored = serde_json::from_value::<ResolutionStateWire>(wire)
            .expect("v1 positioned batch restores")
            .into_game_state();
        let owner = restored
            .active_batch_delivery()
            .and_then(|batch| batch.paused_current.as_ref())
            .expect("the v1 delivery owner restores as the active batch delivery");
        assert_eq!(
            event_placement(&owner.expected_event),
            Some(LibraryPosition::Bottom),
            "the v1 owner copy follows the carrier mirror through the v1 owner root"
        );
        assert_parked_position(&restored, first, Some(LibraryPosition::Bottom));
    }

    /// F-A (CR 616.1 + CR 701.24a): the library placement must survive a SECOND
    /// sequential park on the same event. The placement rides on the proposed
    /// `ZoneChange` event through each park (no `PendingReplacement` mirror): the
    /// first optional redirect parks, declining it re-enters `pipeline_loop`, which
    /// finds a SECOND optional redirect that became applicable in the interim and
    /// re-parks the same proposed event. The FINAL delivery (after declining both)
    /// must still place the card at the requested index instead of the tail
    /// auto-shuffling it away.
    ///
    /// Supplemental synthetic defensive fixture, not a legal public sequence:
    /// the second redirect is gated by `UnlessControlsMatching` on a sentinel
    /// creature so it is suppressed on the first scan and becomes applicable once
    /// the sentinel is manually removed between the two choices. The separate
    /// `canonical_placement_survives_public_repeated_choices` regression covers
    /// the public sequence without post-prompt edits. Before the fix the re-park reset the
    /// placement to `None`, so the final delivery shuffled — the order assertion
    /// below fails (and the `ShuffledLibrary` absence assertion guards against a
    /// seed-identity permutation false-pass).
    #[test]
    fn library_placement_survives_two_sequential_parks() {
        fn optional_library_exile_redirect(
            condition: Option<ReplacementCondition>,
        ) -> ReplacementDefinition {
            let mut def = ReplacementDefinition::new(ReplacementEvent::Moved)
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
                .destination_zone(Zone::Library);
            if let Some(condition) = condition {
                def = def.condition(condition);
            }
            def
        }

        let mut state = GameState::new_two_player(42);
        let a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            Zone::Library,
        );
        let b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "B".to_string(),
            Zone::Library,
        );
        state.players[0].library = crate::im::vector![a, b];

        // Sentinel creature that suppresses the second redirect until removed.
        let sentinel = create_object(
            &mut state,
            CardId(90010),
            PlayerId(0),
            "Sentinel".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&sentinel)
            .unwrap()
            .card_types
            .core_types = vec![crate::types::card_type::CoreType::Creature];

        // Redirect #1: always applicable. Redirect #2: suppressed while the
        // controller controls a creature (the sentinel).
        let r1 = create_object(
            &mut state,
            CardId(90004),
            PlayerId(0),
            "Redirect One".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&r1)
            .unwrap()
            .replacement_definitions
            .push(optional_library_exile_redirect(None));

        let r2 = create_object(
            &mut state,
            CardId(90005),
            PlayerId(0),
            "Redirect Two".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&r2)
            .unwrap()
            .replacement_definitions
            .push(optional_library_exile_redirect(Some(
                ReplacementCondition::UnlessControlsMatching {
                    filter: TargetFilter::Typed(
                        TypedFilter::new(TypeFilter::Creature)
                            .controller(crate::types::ability::ControllerRef::You),
                    ),
                },
            )));

        let placed = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Placed".to_string(),
            Zone::Graveyard,
        );

        let mut events = Vec::new();
        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(placed, Zone::Library, placed)
                .at_library_position(LibraryPosition::Top),
            &mut events,
        );

        // Only redirect #1 applies (the sentinel suppresses #2), so this is a
        // single-candidate optional park that stashes the placement.
        let ZoneMoveResult::NeedsChoice(chooser) = result else {
            panic!("expected the first optional redirect to park, got a non-pausing result");
        };
        assert_eq!(
            state
                .pending_replacement
                .as_ref()
                .and_then(|p| event_placement(&p.proposed)),
            Some(LibraryPosition::Top),
            "the first parked record must stash the requested library placement"
        );

        // Remove the sentinel so redirect #2 becomes applicable on the re-scan.
        state.battlefield.retain(|id| *id != sentinel);
        state.objects.remove(&sentinel);

        // Decline the first redirect — the resume re-enters pipeline_loop, finds
        // redirect #2 now applicable, and re-parks. Without the fix this re-park
        // carries `library_placement: None`.
        state.priority_player = chooser;
        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("resume first replacement choice");

        assert!(
            state.pending_replacement.is_some(),
            "the second optional redirect must re-park after the sentinel is removed"
        );
        assert_eq!(
            state
                .pending_replacement
                .as_ref()
                .and_then(|p| event_placement(&p.proposed)),
            Some(LibraryPosition::Top),
            "the re-parked record must still carry the placement threaded from the first park",
        );

        // Decline the second redirect — the event resolves as the original plain
        // library ZoneChange and delivers to the library at the requested index.
        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("resume second replacement choice");

        // The discriminating assertion: the placed card must land at the requested
        // top index with the existing order preserved. Before the fix the second
        // park reset the placement to `None` and the delivery tail auto-shuffled
        // the requested position away.
        assert_eq!(state.objects[&placed].zone, Zone::Library);
        assert_eq!(
            state.players[0].library.iter().copied().collect::<Vec<_>>(),
            vec![placed, a, b],
            "after two declined parks the placement must still honor LibraryPosition::Top"
        );
        assert_finished(&state);
    }

    /// A newly produced simultaneous move must park as a child of an existing
    /// BatchDelivery owner, not replace that parent. The real batch producer
    /// below reaches a CR 616.1 ordering prompt; this fails if initial parking
    /// uses the re-pause transition instead of `push_batch_delivery`.
    #[test]
    fn new_batch_delivery_parks_inside_an_existing_batch_parent() {
        let mut state = GameState::new_two_player(43);
        let mut parent_group = state.allocate_logical_zone_change_group(&[]);
        parent_group
            .latch_immediately_before(Vec::new(), Vec::new())
            .expect("parent batch retains its pre-delivery latch");
        let parent_group_id = parent_group.logical_group_id;
        state.push_batch_delivery(PendingBatchDeliveries {
            component_delivery_parent: None,
            library_reorder: None,
            logical_zone_change_group: parent_group,
            paused_current: None,
            remaining: Vec::new(),
            destination: Zone::Graveyard,
            source_id: None,
            enter_tapped: EtbTapState::Unspecified,
            exile_tracking: ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: Vec::new(),
            zone_change_record_start: 0,
            deferred_events: Vec::new(),
            staged: None,
            pre_entry_battlefield: None,
        });
        install_library_to_exile_redirect(&mut state);
        install_library_to_exile_redirect(&mut state);
        let first = create_object(
            &mut state,
            CardId(90031),
            PlayerId(0),
            "Nested batch first".to_string(),
            Zone::Graveyard,
        );
        let second = create_object(
            &mut state,
            CardId(90032),
            PlayerId(0),
            "Nested batch second".to_string(),
            Zone::Graveyard,
        );

        assert!(matches!(
            move_objects_simultaneously(
                &mut state,
                vec![
                    ZoneMoveRequest::effect(first, Zone::Library, first),
                    ZoneMoveRequest::effect(second, Zone::Library, second),
                ],
                &mut Vec::new(),
            ),
            SimultaneousMoveResult::NeedsChoice(owner)
                if state.active_batch_delivery().is_some_and(|pending|
                    pending.logical_zone_change_group.logical_group_id == owner.0.group())
        ));
        let frames = state.resolution_stack.iter().collect::<Vec<_>>();
        assert!(matches!(
            frames.as_slice(),
            [ResolutionFrame::BatchDelivery(parent), ResolutionFrame::BatchDelivery(child)]
                if parent.logical_zone_change_group.logical_group_id == parent_group_id
                    && child.remaining == vec![second]
        ));
    }
}

#[cfg(test)]
mod parsed_leyline_card_scoping_tests {
    use super::*;
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::game::triggers::process_triggers;
    use crate::parser::oracle_replacement::parse_replacement_line;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, Effect, QuantityExpr, TargetFilter, TriggerDefinition,
    };
    use crate::types::triggers::TriggerMode;

    /// End-to-end pin of the live Leyline of the Void bug (zone pipeline
    /// tranche 3, parser card-scoping): the def installed here is the REAL
    /// PARSED output of Leyline's oracle line — not a hand-built mirror — so
    /// any parser-shape drift that breaks the matcher path turns this red.
    ///
    /// CR 111.1: tokens are not cards, so Leyline's "a card" subject must NOT
    /// match a dying token: the opponent's token reaches the GRAVEYARD (its
    /// dies-trigger fires per CR 603.6c look-back, then CR 111.7 ceases it),
    /// while an opponent's dying nontoken CARD is exiled instead (CR 614.6).
    #[test]
    fn parsed_leyline_token_dies_to_graveyard_card_is_exiled() {
        let mut sc = GameScenario::new();
        let leyline = sc.add_creature(P0, "Leyline of the Void", 0, 0).id();
        let token = sc.add_creature(P1, "Zombie Token", 2, 2).id();
        let card_creature = sc.add_creature(P1, "Zombie", 2, 2).id();
        let mut state = sc.state;
        state.objects.get_mut(&token).unwrap().is_token = true;

        let def = parse_replacement_line(
            "If a card would be put into an opponent's graveyard from anywhere, exile it instead.",
            "Leyline of the Void",
        )
        .expect("Leyline of the Void's replacement line must parse");
        state
            .objects
            .get_mut(&leyline)
            .unwrap()
            .replacement_definitions
            .push(def);

        // Blood Artist-class observable: a self-scoped dies trigger on the token.
        state
            .objects
            .get_mut(&token)
            .unwrap()
            .trigger_definitions
            .push(
                TriggerDefinition::new(TriggerMode::ChangesZone)
                    .valid_card(TargetFilter::SelfRef)
                    .origin(Zone::Battlefield)
                    .destination(Zone::Graveyard)
                    .trigger_zones(vec![Zone::Battlefield])
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::GainLife {
                            amount: QuantityExpr::Fixed { value: 1 },
                            player: TargetFilter::Controller,
                        },
                    ))
                    .description("When this creature dies, you gain 1 life.".to_string()),
            );

        // The opponent's TOKEN dies through the real pipeline.
        let mut events = Vec::new();
        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(token, Zone::Graveyard, token),
            &mut events,
        );
        assert!(matches!(result, ZoneMoveResult::Done));
        assert_eq!(
            state.objects[&token].zone,
            Zone::Graveyard,
            "CR 111.1: 'a card' excludes tokens — the dying token must reach the \
             graveyard, not be exiled (the pre-tranche-3 live bug)"
        );
        process_triggers(&mut state, &events);
        assert!(
            !state.stack.is_empty(),
            "the token's dies-trigger must fire (CR 603.6c look-back) — exiling \
             it instead suppressed Blood Artist-class triggers"
        );

        // Contrast: the opponent's nontoken CARD is exiled by the same def.
        let mut events = Vec::new();
        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(card_creature, Zone::Graveyard, card_creature),
            &mut events,
        );
        assert!(matches!(result, ZoneMoveResult::Done));
        assert_eq!(
            state.objects[&card_creature].zone,
            Zone::Exile,
            "CR 614.6: the opponent's dying nontoken card is exiled instead"
        );
    }
}

#[cfg(test)]
mod face_down_exile_entry_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        FaceDownProfile, FilterProp, StaticDefinition, TargetFilter, TypeFilter, TypedFilter,
    };
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::CardId;
    use crate::types::statics::StaticMode;

    /// CR 708.2a + CR 400.4a + CR 400.7: a NON-permanent (instant/sorcery) card
    /// put onto the battlefield face down from EXILE must still enter as a
    /// face-down 2/2 creature.
    ///
    /// This pins the Exile-origin corner of the manifest/face-down entry path.
    /// `move_to_zone` runs the instant/sorcery battlefield-entry guard BEFORE
    /// `apply_zone_exit_cleanup`, so the early pre-flag in
    /// `deliver_replaced_zone_change` is what carries the non-permanent past the
    /// guard. But `apply_zone_exit_cleanup` then clears `face_down` on every
    /// exile exit (the CR 400.7 foretold/exile reset), so the final face-down
    /// state must be re-asserted by `apply_face_down_entry_profile` after the
    /// move. Without that authoritative re-assertion the card would land on the
    /// battlefield face UP, leaking the hidden card. A Library/Hand origin never
    /// hits that exile reset, so Exile is the discriminating origin to test.
    #[test]
    fn nonpermanent_manifested_from_exile_enters_face_down() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(70001),
            PlayerId(0),
            "Manifest Source".to_string(),
            Zone::Battlefield,
        );
        let card = create_object(
            &mut state,
            CardId(70002),
            PlayerId(0),
            "Hidden Instant".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&card).unwrap();
            obj.card_types.core_types = vec![CoreType::Instant];
            obj.base_card_types = obj.card_types.clone();
        }

        let mut events = Vec::new();
        let result = move_object(
            &mut state,
            ZoneMoveRequest::effect(card, Zone::Battlefield, source)
                .face_down(FaceDownProfile::vanilla_2_2()),
            &mut events,
        );

        assert!(matches!(result, ZoneMoveResult::Done));
        let obj = state.objects.get(&card).expect("manifested object");
        assert_eq!(
            obj.zone,
            Zone::Battlefield,
            "a non-permanent put onto the battlefield face down from exile must \
             enter, not be bounced by the instant/sorcery guard"
        );
        assert!(
            obj.face_down,
            "the exile-exit cleanup clears face_down mid-move (CR 400.7); the \
             entry must re-assert it so the card does not leak face up"
        );
        assert_eq!(obj.power, Some(2), "a face-down card is a 2/2 (CR 708.2a)");
        assert_eq!(
            obj.toughness,
            Some(2),
            "a face-down card is a 2/2 (CR 708.2a)"
        );
        assert!(
            obj.card_types.core_types.contains(&CoreType::Creature),
            "a face-down card presents as a creature regardless of its hidden type"
        );
        assert!(
            obj.back_face.is_some(),
            "the real (hidden) card must be preserved in back_face for turn-face-up"
        );
    }

    /// CR 614.1d regression: a face-down (manifest/morph) entry BLOCKED by a
    /// `CantEnterBattlefieldFrom` static (Grafdigger's Cage) must leave the card
    /// completely unchanged in its origin zone — never stranded face down.
    ///
    /// `deliver_replaced_zone_change` flags the object face down up front so the
    /// instant/sorcery battlefield-entry guard accepts a manifested non-permanent.
    /// But `move_to_zone` separately rejects the entry (returning without moving)
    /// when Grafdigger's Cage blocks a creature card in a graveyard/library. The
    /// preflight flag must then be rolled back AND the face-down profile must not
    /// be applied — otherwise a blocked manifest would corrupt the hidden card
    /// left behind in the library (it would be marked face down / morphed in place
    /// for a move that never happened).
    #[test]
    fn blocked_battlefield_entry_does_not_strand_card_face_down() {
        let mut state = GameState::new_two_player(42);

        let source = create_object(
            &mut state,
            CardId(70101),
            PlayerId(0),
            "Manifest Source".to_string(),
            Zone::Battlefield,
        );

        // Grafdigger's Cage: "Creature cards in graveyards and libraries can't
        // enter the battlefield." Affected = creature cards in graveyard/library.
        let cage = create_object(
            &mut state,
            CardId(70102),
            PlayerId(0),
            "Grafdigger's Cage".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&cage).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.static_definitions.push(
                StaticDefinition::new(StaticMode::CantEnterBattlefieldFrom).affected(
                    TargetFilter::Typed(
                        TypedFilter::default()
                            .with_type(TypeFilter::Creature)
                            .properties(vec![FilterProp::InAnyZone {
                                zones: vec![Zone::Graveyard, Zone::Library],
                            }]),
                    ),
                ),
            );
        }

        // A creature card in the library — the manifest target the Cage blocks.
        let card = create_object(
            &mut state,
            CardId(70103),
            PlayerId(0),
            "Caged Creature".to_string(),
            Zone::Library,
        );
        {
            let obj = state.objects.get_mut(&card).unwrap();
            obj.card_types.core_types = vec![CoreType::Creature];
            obj.base_card_types = obj.card_types.clone();
        }

        let mut events = Vec::new();
        let _ = move_object(
            &mut state,
            ZoneMoveRequest::effect(card, Zone::Battlefield, source)
                .face_down(FaceDownProfile::vanilla_2_2()),
            &mut events,
        );

        let obj = state.objects.get(&card).expect("blocked card still exists");
        assert_eq!(
            obj.zone,
            Zone::Library,
            "a CantEnterBattlefieldFrom static must keep the card in its origin zone"
        );
        assert!(
            !obj.face_down,
            "a blocked manifest must roll back the face-down preflight flag, not \
             strand the card face down (CR 614.1d)"
        );
        assert!(
            obj.back_face.is_none(),
            "the face-down profile must not be applied to a card whose entry was \
             rejected — the hidden card must be left unchanged"
        );
    }
}

/// pod-lab loop-3 Q5: verifies the `move_to_zone`/`deliver_replaced_zone_change`
/// incremental-flush carve-out through the FULL production pipeline
/// (`move_object`/`ZoneMoveRequest::effect`), not just `zones::move_to_zone` in
/// isolation — so `entered_battlefield`/`took_plain_zone_transfer`, computed in
/// this file, are genuinely exercised. Every assertion reads
/// `state.layers_dirty` directly (the dirty-lattice/flush-arm seam itself),
/// not just final board state, per this fix's own verification-matrix
/// requirement that a test must fail if the carve-out is reverted or
/// mis-scoped — board state alone is identical either way for a plain
/// creature entry, so it cannot prove which path was taken.
#[cfg(test)]
mod layers_incremental_flush_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        ContinuousModification, FilterProp, StaticDefinition, TargetFilter, TypeFilter, TypedFilter,
    };
    use crate::types::card_type::CoreType;
    use crate::types::game_state::LayersDirty;
    use crate::types::identifiers::CardId;
    use crate::types::statics::StaticMode;

    fn reset_clean(state: &mut GameState) {
        state.layers_dirty = LayersDirty::Clean;
    }

    /// Row 1 (verification matrix): the dominant real-game case — a plain
    /// creature resolving from the Stack — takes the cheap `EnteredObjects`
    /// path, not `Full`. This is the fix's entire perf payoff; if this
    /// assertion regresses to `Full`, the carve-out has been reverted or
    /// over-narrowed.
    #[test]
    fn stack_to_battlefield_plain_entry_marks_entered_not_full() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(80001),
            PlayerId(0),
            "Effect Source".to_string(),
            Zone::Battlefield,
        );
        let spell = create_object(
            &mut state,
            CardId(80002),
            PlayerId(0),
            "Vanilla Creature".to_string(),
            Zone::Stack,
        );
        reset_clean(&mut state);

        let mut events = Vec::new();
        let _ = move_object(
            &mut state,
            ZoneMoveRequest::effect(spell, Zone::Battlefield, source),
            &mut events,
        );

        assert_eq!(state.objects[&spell].zone, Zone::Battlefield);
        match &state.layers_dirty {
            LayersDirty::EnteredObjects(ids) => {
                assert!(
                    ids.contains(&spell),
                    "the entering object must be tracked in EnteredObjects"
                );
            }
            other => panic!(
                "a plain Stack-to-Battlefield entry must take the incremental \
                 EnteredObjects path, got {other:?}"
            ),
        }
    }

    /// Row 2: Hand->Battlefield (land plays, Elvish Piper, Sneak Attack, Show
    /// and Tell) must keep forcing `Full` UNCONDITIONALLY. `layers.rs`'s
    /// zone-reading classifier hardcodes `QuantityRef::HandSize` to `false`,
    /// so a live HandSize-gated static (Carnage Interpreter class) would go
    /// undetected by `static_dependency_before`/`after` alone — this
    /// unconditional exclusion is that class's only protection.
    #[test]
    fn hand_to_battlefield_still_marks_full_via_pipeline() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(80011),
            PlayerId(0),
            "Effect Source".to_string(),
            Zone::Battlefield,
        );
        let land = create_object(
            &mut state,
            CardId(80012),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Hand,
        );
        reset_clean(&mut state);

        let mut events = Vec::new();
        let _ = move_object(
            &mut state,
            ZoneMoveRequest::effect(land, Zone::Battlefield, source),
            &mut events,
        );

        assert_eq!(state.objects[&land].zone, Zone::Battlefield);
        assert!(
            matches!(state.layers_dirty, LayersDirty::Full),
            "a Hand-origin battlefield entry must still force a full \
             re-evaluation, got {:?}",
            state.layers_dirty
        );
    }

    /// Row 7b (round-3 review blocker): Exile->Battlefield (reanimation,
    /// flicker return, "you may cast this from exile") must ALSO keep forcing
    /// `Full` unconditionally, for the identical reason as Hand.
    /// `QuantityRef::CardsExiledBySource`/`ExiledCardPower`/`TrackedSetSize`/
    /// `FilteredTrackedSetSize`/`TrackedSetAggregate` (Unlicensed Hearse,
    /// Veteran Survivor, Sutured Ghoul class) are ALL hardcoded to `false` in
    /// the same classifier, and their count is live-filtered on
    /// `obj.zone == Zone::Exile` — it changes the instant a linked card
    /// leaves Exile, with no Axis-2 flush-time analog to catch it.
    #[test]
    fn exile_to_battlefield_still_marks_full_via_pipeline() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(80021),
            PlayerId(0),
            "Effect Source".to_string(),
            Zone::Battlefield,
        );
        let exiled = create_object(
            &mut state,
            CardId(80022),
            PlayerId(0),
            "Exiled Creature".to_string(),
            Zone::Exile,
        );
        reset_clean(&mut state);

        let mut events = Vec::new();
        let _ = move_object(
            &mut state,
            ZoneMoveRequest::effect(exiled, Zone::Battlefield, source),
            &mut events,
        );

        assert_eq!(state.objects[&exiled].zone, Zone::Battlefield);
        assert!(
            matches!(state.layers_dirty, LayersDirty::Full),
            "an Exile-origin battlefield entry must still force a full \
             re-evaluation, got {:?}",
            state.layers_dirty
        );
    }

    /// Row 3: a battlefield entry REJECTED by a `CantEnterBattlefieldFrom`
    /// static (Grafdigger's Cage class, CR 614.1d) must still mark `Full` via
    /// `zone_pipeline.rs`'s `entered_battlefield` gate — `move_to_zone` never
    /// reaches its own (now axis-gated) mark block for a rejected entry at
    /// all, so this file's redundant check is the ONLY thing marking
    /// anything for this case, exactly as before the carve-out existed.
    #[test]
    fn rejected_battlefield_entry_still_marks_full() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(80031),
            PlayerId(0),
            "Effect Source".to_string(),
            Zone::Battlefield,
        );
        let cage = create_object(
            &mut state,
            CardId(80032),
            PlayerId(0),
            "Grafdigger's Cage".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&cage).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.static_definitions.push(
                StaticDefinition::new(StaticMode::CantEnterBattlefieldFrom).affected(
                    TargetFilter::Typed(
                        TypedFilter::default()
                            .with_type(TypeFilter::Creature)
                            .properties(vec![FilterProp::InAnyZone {
                                zones: vec![Zone::Graveyard, Zone::Library],
                            }]),
                    ),
                ),
            );
        }
        let caged = create_object(
            &mut state,
            CardId(80033),
            PlayerId(0),
            "Caged Creature".to_string(),
            Zone::Library,
        );
        {
            let obj = state.objects.get_mut(&caged).unwrap();
            obj.card_types.core_types = vec![CoreType::Creature];
            obj.base_card_types = obj.card_types.clone();
        }
        reset_clean(&mut state);

        let mut events = Vec::new();
        let _ = move_object(
            &mut state,
            ZoneMoveRequest::effect(caged, Zone::Battlefield, source),
            &mut events,
        );

        assert_eq!(
            state.objects[&caged].zone,
            Zone::Library,
            "a CantEnterBattlefieldFrom static must keep the card in its origin zone"
        );
        assert!(
            matches!(state.layers_dirty, LayersDirty::Full),
            "a rejected battlefield entry must still force a full \
             re-evaluation via entered_battlefield, got {:?}",
            state.layers_dirty
        );
    }

    /// F5 (CodeRabbit, PR #6777 round): the incremental `EnteredObjects` path
    /// (Row 1) is only safe when nothing on the board reads membership of the
    /// entering object's origin or destination zone. A Graveyard->Battlefield
    /// entry (reanimation) is neither the Hand nor Exile carve-out, so it
    /// would wrongly take the cheap path unless `static_dependency_before`/
    /// `after` itself catches it: a live static (Tarmogoyf class) whose
    /// `affected` filter reads `Zone::Graveyard` must still force `Full` when
    /// a card leaves that zone for the battlefield. Round 4: the watcher
    /// carries a real modification (it sources a live effect) and the fixture
    /// is primed by a real flush, so the before arm is proven through the
    /// INDEXED path — bucket membership asserted, no empty-index fallback.
    #[test]
    fn battlefield_entry_with_static_dependency_marks_full_via_pipeline() {
        let mut state = GameState::new_two_player(42);
        let watcher = create_object(
            &mut state,
            CardId(80041),
            PlayerId(0),
            "Graveyard Watcher".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&watcher).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            // Round-4 fix (maintainer, PR #6777): a real companion modification
            // so the watcher sources a LIVE continuous effect — active effects
            // are built by iterating `def.modifications`
            // (`active_continuous_effects_from_static_definitions`), so an
            // affected-filter-only def would source nothing.
            obj.static_definitions.push(
                StaticDefinition::new(StaticMode::Continuous)
                    .affected(TargetFilter::Typed(
                        TypedFilter::default()
                            .with_type(TypeFilter::Creature)
                            .properties(vec![FilterProp::InAnyZone {
                                zones: vec![Zone::Graveyard],
                            }]),
                    ))
                    .modifications(vec![ContinuousModification::AddPower { value: 1 }]),
            );
        }
        let source = create_object(
            &mut state,
            CardId(80042),
            PlayerId(0),
            "Effect Source".to_string(),
            Zone::Battlefield,
        );
        let reanimated = create_object(
            &mut state,
            CardId(80043),
            PlayerId(0),
            "Graveyard Creature".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&reanimated).unwrap();
            obj.card_types.core_types = vec![CoreType::Creature];
            obj.base_card_types = obj.card_types.clone();
        }
        // Round-4 fix (maintainer, PR #6777): prime with a real flush so the
        // live watcher is INDEXED, then prove the before arm fires through the
        // indexed path (buckets non-empty — no empty-index fallback involved).
        crate::game::layers::mark_layers_full(&mut state);
        crate::game::layers::flush_layers(&mut state);
        assert_eq!(
            state.static_source_index.battlefield_sources.len(),
            1,
            "fixture premise: the live graveyard-reading watcher is indexed after the priming flush"
        );
        assert!(
            crate::game::layers::static_layer_dependency_for_zone_transition(
                &state,
                reanimated,
                Zone::Graveyard,
                Zone::Battlefield
            ),
            "the indexed watcher must make the pre-transition dependency check true"
        );

        let mut events = Vec::new();
        let _ = move_object(
            &mut state,
            ZoneMoveRequest::effect(reanimated, Zone::Battlefield, source),
            &mut events,
        );

        assert_eq!(state.objects[&reanimated].zone, Zone::Battlefield);
        assert!(
            matches!(state.layers_dirty, LayersDirty::Full),
            "a Graveyard-origin battlefield entry with a live zone-membership-dependent static must force a full re-evaluation via static_dependency_before/after, got {:?}",
            state.layers_dirty
        );
    }

    /// F5 discrimination companion (maintainer, PR #6777 round 2): the sibling
    /// test's watcher static is live on the battlefield BEFORE the transition,
    /// and `move_object` ORs `static_dependency_before || static_dependency_after`
    /// — so that test alone cannot catch the post-entry arm being dropped.
    /// Here the zone-reading static rides ON the entering object itself: while
    /// it sits in the Graveyard it is not a static-effect source (only
    /// battlefield/command objects generate continuous effects), so the
    /// before-check is false, and only the post-entry re-check
    /// (`static_dependency_after`) can see the now-live static and force
    /// `Full`. Removing the after arm turns this mark into the cheap
    /// `EnteredObjects` path and fails this test.
    #[test]
    fn battlefield_entry_whose_own_zone_reading_static_marks_full_post_entry() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(80044),
            PlayerId(0),
            "Effect Source".to_string(),
            Zone::Battlefield,
        );
        let entering_watcher = create_object(
            &mut state,
            CardId(80045),
            PlayerId(0),
            "Entering Graveyard Watcher".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&entering_watcher).unwrap();
            obj.card_types.core_types = vec![CoreType::Creature];
            obj.base_card_types = obj.card_types.clone();
            // Round-4 fix (maintainer, PR #6777): a real companion modification
            // so the arriving watcher sources a LIVE continuous effect once on
            // the battlefield (active effects iterate `def.modifications`).
            obj.static_definitions.push(
                StaticDefinition::new(StaticMode::Continuous)
                    .affected(TargetFilter::Typed(
                        TypedFilter::default()
                            .with_type(TypeFilter::Creature)
                            .properties(vec![FilterProp::InAnyZone {
                                zones: vec![Zone::Graveyard],
                            }]),
                    ))
                    .modifications(vec![ContinuousModification::AddPower { value: 1 }]),
            );
        }

        // Round-3 fix (maintainer, PR #6777): prime with a REAL layer flush so
        // the fixture carries exactly the index state production would — not a
        // hand-reset that leaves `static_source_index` unbuilt. For this board
        // shape the rebuild leaves the index PRECISELY empty:
        // `StaticSourceIndex::rebuild_from_state` keys on generators only
        // (static_source_index.rs), the lone battlefield object carries no
        // static, and the graveyard watcher sits outside both indexed buckets.
        // At the post-entry check the index is then stale-EMPTY, not
        // legitimately empty: the watcher has arrived and IS a generator, but
        // nothing rebuilds the index mid-move, so `use_fallback` in
        // `for_each_static_effect_source` fires and the direct scan sees the
        // newcomer. That is exactly the production shape of "the first
        // generator enters a generator-free board" — reached in any real game
        // — so the `Full` mark pinned here is live behavior, not a recovery
        // path for hand-built state. The populated-bucket shape, where the
        // after arm provably cannot see the newcomer, is pinned by
        // `populated_index_entry_defers_zone_reading_static_to_flush_escalation`.
        crate::game::layers::mark_layers_full(&mut state);
        crate::game::layers::flush_layers(&mut state);
        assert!(
            matches!(state.layers_dirty, LayersDirty::Clean),
            "priming flush must leave the dirty lattice clean, got {:?}",
            state.layers_dirty
        );
        assert!(
            state.static_source_index.battlefield_sources.is_empty()
                && state.static_source_index.command_sources.is_empty(),
            "fixture premise: a generator-free board rebuilds to a precisely empty index"
        );

        // Precondition for discrimination: with the watcher still in the
        // Graveyard, no battlefield/command object reads zone membership, so
        // the pre-transition check must come up empty and the post-entry arm
        // is the only guard under test.
        assert!(
            !crate::game::layers::static_layer_dependency_for_zone_transition(
                &state,
                entering_watcher,
                Zone::Graveyard,
                Zone::Battlefield
            ),
            "fixture invalid: a pre-transition static dependency would let the before arm mask the after arm"
        );

        let mut events = Vec::new();
        let _ = move_object(
            &mut state,
            ZoneMoveRequest::effect(entering_watcher, Zone::Battlefield, source),
            &mut events,
        );

        assert_eq!(state.objects[&entering_watcher].zone, Zone::Battlefield);
        assert!(
            matches!(state.layers_dirty, LayersDirty::Full),
            "an entering object that itself carries a zone-membership-reading static must force a full re-evaluation via static_dependency_after (the before check is provably false here), got {:?}",
            state.layers_dirty
        );
    }

    /// Round-3 companion (maintainer, PR #6777): the POPULATED-index shape.
    /// With an unrelated generator on the battlefield the indexed buckets are
    /// non-empty, and the mid-mutation dependency checks read a stale-by-design
    /// index (rebuilt only at the top of a flush pass — see the "Authority"
    /// note in static_source_index.rs): the just-entered watcher is not yet a
    /// bucket member, so BOTH the before and after arms are false and
    /// `move_object` proposes the cheap `EnteredObjects` mark. Safety for this
    /// shape is delivered at flush time, not at the mutation site:
    /// `prepare_incremental_flush` escalates to a full pass (arm (1) of
    /// `entered_object_blocks_incremental` fires first on the entering
    /// object's live continuous effect; the recipient-sourced active-effect
    /// check just after the index rebuild is a redundant backstop). This
    /// test pins that handoff end-to-end — cheap mark at the seam, escalation
    /// plus full evaluation at the flush — so neither half of the contract can
    /// silently regress.
    ///
    /// #10400 note: the per-object zone-of-function term in
    /// `static_layer_dependency_for_zone_transition` reads `state.objects`
    /// directly, so it too bypasses the stale-by-design index for the MOVED
    /// SOURCE's own statics. This test's assertions are unchanged because its
    /// fixture's definitions carry empty `active_zones`, which the term
    /// deliberately does not match.
    #[test]
    fn populated_index_entry_defers_zone_reading_static_to_flush_escalation() {
        let mut state = GameState::new_two_player(42);
        let generator = create_object(
            &mut state,
            CardId(80046),
            PlayerId(0),
            "Benign Generator".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&generator).unwrap();
            obj.card_types.core_types = vec![CoreType::Creature];
            obj.base_card_types = obj.card_types.clone();
            // Plain typed filter: no InZone/InAnyZone prop, so per
            // `target_filter_reads_zone` it reads membership of NEITHER
            // transition zone — it exists only to populate the index bucket.
            obj.static_definitions.push(
                StaticDefinition::new(StaticMode::Continuous)
                    .affected(TargetFilter::Typed(
                        TypedFilter::default().with_type(TypeFilter::Creature),
                    ))
                    .modifications(vec![ContinuousModification::AddPower { value: 1 }]),
            );
        }
        let source = create_object(
            &mut state,
            CardId(80047),
            PlayerId(0),
            "Effect Source".to_string(),
            Zone::Battlefield,
        );
        let entering_watcher = create_object(
            &mut state,
            CardId(80048),
            PlayerId(0),
            "Entering Graveyard Watcher".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&entering_watcher).unwrap();
            obj.card_types.core_types = vec![CoreType::Creature];
            obj.base_card_types = obj.card_types.clone();
            // A real modification (not just a zone-reading affected filter) so
            // the entered object sources a live continuous effect once on the
            // battlefield — the exact condition `entered_object_blocks_incremental`
            // arm (1) escalates on.
            obj.static_definitions.push(
                StaticDefinition::new(StaticMode::Continuous)
                    .affected(TargetFilter::Typed(
                        TypedFilter::default()
                            .with_type(TypeFilter::Creature)
                            .properties(vec![FilterProp::InAnyZone {
                                zones: vec![Zone::Graveyard],
                            }]),
                    ))
                    .modifications(vec![ContinuousModification::AddPower { value: 1 }]),
            );
        }

        crate::game::layers::mark_layers_full(&mut state);
        crate::game::layers::flush_layers(&mut state);
        assert_eq!(
            state.static_source_index.battlefield_sources.len(),
            1,
            "fixture premise: exactly the benign generator is indexed after the priming flush"
        );
        assert!(
            !crate::game::layers::static_layer_dependency_for_zone_transition(
                &state,
                entering_watcher,
                Zone::Graveyard,
                Zone::Battlefield
            ),
            "fixture invalid: the generator must not read either transition zone"
        );

        let mut events = Vec::new();
        let _ = move_object(
            &mut state,
            ZoneMoveRequest::effect(entering_watcher, Zone::Battlefield, source),
            &mut events,
        );

        assert_eq!(state.objects[&entering_watcher].zone, Zone::Battlefield);
        assert!(
            matches!(state.layers_dirty, LayersDirty::EnteredObjects(_)),
            "with populated (stale-by-design) buckets the mutation-site arms cannot see the entering object's own static; the cheap mark is the designed outcome here, got {:?}",
            state.layers_dirty
        );

        crate::game::perf_counters::reset();
        crate::game::layers::flush_layers(&mut state);
        let counters = crate::game::perf_counters::snapshot();
        assert_eq!(
            counters.layers_escalated, 1,
            "flush must escalate: the entered object sources a live continuous effect"
        );
        assert_eq!(
            counters.layers_full_eval, 1,
            "the escalation must land in a full evaluation"
        );
    }
}

/// CR 712.14a building-block tests for the effect-driven transformed battlefield
/// entry (Esper Origins class). Both drive `execute_zone_move_with_terminal`
/// directly (not the raw `zones::move_to_zone`), so the full
/// `deliver_replaced_zone_change` plain-fallback wiring — including the
/// `move_to_zone_with_entry_flags(..., enter_transformed)` thread — is exercised.
#[cfg(test)]
mod effect_driven_transformed_entry_tests {
    use super::*;
    use crate::game::game_object::BackFaceData;
    use crate::game::layers::{evaluate_layers, flush_layers, mark_layers_full};
    use crate::game::zones::create_object;
    use crate::types::ability::{
        ContinuousModification, ControllerRef, FilterProp, StaticCondition, TypeFilter, TypedFilter,
    };
    use crate::types::card_type::{CardType, CoreType};
    use crate::types::game_state::LayersDirty;
    use crate::types::identifiers::CardId;
    use crate::types::keywords::Keyword;

    /// CR 712.14a (2nd sentence) regression guard: a SINGLE-FACED object
    /// instructed to enter transformed cannot enter the battlefield — it remains
    /// in its origin zone (Exile).
    ///
    /// This guards the PRE-EXISTING belt-and-suspenders early-return inside
    /// `execute_zone_move_with_applied_terminal` (before the `zones.rs` SF1 guard
    /// is reached). It passes both before and after the fix; its role is to pin
    /// the CR 712.14a-2nd-sentence path against the SF1 guard rewrite ever being
    /// regressed to a front-face fallback on the full-pipeline route.
    #[test]
    fn single_faced_object_instructed_enter_transformed_remains() {
        let mut state = GameState::new_two_player(42);
        let object_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Single Faced".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&object_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            // back_face intentionally left None (single-faced).
        }

        let mut events = Vec::new();
        let result = execute_zone_move_with_terminal(
            &mut state,
            object_id,
            Zone::Exile,
            Zone::Battlefield,
            object_id,
            None,
            true, // enter_transformed
            EtbTapState::Unspecified,
            false,
            None,
            &[],
            None,
            false,
            None,
            None,
            &mut events,
        );

        assert!(
            matches!(
                result,
                ZoneMoveTerminalResult::Completed(ZoneMoveCompletion::Remained)
            ),
            "CR 712.14a 2nd sentence: a single-faced object instructed to enter \
             transformed must remain"
        );
        assert_eq!(
            state.objects[&object_id].zone,
            Zone::Exile,
            "the single-faced object must stay in Exile"
        );
    }

    /// CR 712.14a CONTROL: a DFC with a PERMANENT front face (Creature) and a
    /// PERMANENT back face (Land) instructed to enter transformed still lands in
    /// Battlefield and ends up transformed. Passes before and after the fix — the
    /// entry-face rewrite must not be front-regressive, and `enter_back_face_up`
    /// must still fire after the guarded entry.
    #[test]
    fn mdfc_permanent_front_transformed_entry_still_lands() {
        let mut state = GameState::new_two_player(42);
        let object_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "MDFC Front".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&object_id).unwrap();
            obj.card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec![],
            };
            obj.base_card_types = obj.card_types.clone();
            obj.back_face = Some(BackFaceData {
                is_swap_snapshot: false,
                trigger_printed_origins: Vec::new(),
                name: "MDFC Back".to_string(),
                power: None,
                toughness: None,
                loyalty: None,
                printed_loyalty: None,
                defense: None,
                card_types: CardType {
                    supertypes: vec![],
                    core_types: vec![CoreType::Land],
                    subtypes: vec![],
                },
                mana_cost: crate::types::mana::ManaCost::default(),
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

        let mut events = Vec::new();
        let result = execute_zone_move_with_terminal(
            &mut state,
            object_id,
            Zone::Exile,
            Zone::Battlefield,
            object_id,
            None,
            true, // enter_transformed
            EtbTapState::Unspecified,
            false,
            None,
            &[],
            None,
            false,
            None,
            None,
            &mut events,
        );

        assert!(
            matches!(result, ZoneMoveTerminalResult::Completed(_)),
            "the DFC entered the battlefield and completed the move"
        );
        let obj = state.objects.get(&object_id).unwrap();
        assert_eq!(
            obj.zone,
            Zone::Battlefield,
            "a permanent-front DFC entering transformed must land on the battlefield"
        );
        assert!(
            obj.transformed,
            "CR 712.14a: the DFC must be transformed (back face) after this entry"
        );
    }

    /// CR 113.6b + CR 400.7 + CR 611.3a: reanimating a source whose static
    /// functions from the graveyard stops that static, so recipients' cached
    /// characteristics must be re-derived through the production pipeline.
    ///
    /// Reach guard, not a revert probe: with the printed Anger parse the
    /// `IsPresent(Mountain you control)` filter carries
    /// `FilterProp::InZone { zone: Zone::Battlefield }`, which
    /// `static_condition_reads_zone_membership` reads, so for a move whose
    /// destination is the battlefield the pre-existing board-wide term already
    /// proposes `Full` at base. What this row guards is the reach end: the
    /// recipient's applied Haste must lapse after the flush. The revert probes
    /// for the new per-object term are the mill (V2/V7/V8), exile (V5/V10) and
    /// library-placement (V11/V11b/V12) rows, whose source zones the condition
    /// does not read.
    #[test]
    fn reanimated_incarnation_marks_full_and_drops_graveyard_grant() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(80071),
            PlayerId(0),
            "Effect Source".to_string(),
            Zone::Battlefield,
        );
        let mountain = create_object(
            &mut state,
            CardId(80072),
            PlayerId(0),
            "Mountain".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&mountain).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Mountain".to_string());
            obj.base_card_types = obj.card_types.clone();
        }
        let bear = create_object(
            &mut state,
            CardId(80073),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&bear).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.power = Some(2);
            obj.toughness = Some(2);
            obj.base_power = Some(2);
            obj.base_toughness = Some(2);
        }
        let anger = create_object(
            &mut state,
            CardId(80074),
            PlayerId(0),
            "Anger".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&anger).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.static_definitions.push(
                StaticDefinition::continuous()
                    .affected(TargetFilter::Typed(
                        TypedFilter::creature().controller(ControllerRef::You),
                    ))
                    .modifications(vec![ContinuousModification::AddKeyword {
                        keyword: Keyword::Haste,
                    }])
                    .condition(StaticCondition::And {
                        conditions: vec![
                            StaticCondition::SourceInZone {
                                zone: Zone::Graveyard,
                            },
                            StaticCondition::IsPresent {
                                filter: Some(TargetFilter::Typed(TypedFilter {
                                    type_filters: vec![TypeFilter::Subtype("Mountain".to_string())],
                                    controller: Some(ControllerRef::You),
                                    properties: vec![FilterProp::InZone {
                                        zone: Zone::Battlefield,
                                    }],
                                })),
                            },
                        ],
                    })
                    .active_zones(vec![Zone::Graveyard]),
            );
            assert_eq!(
                obj.static_definitions.iter_all().count(),
                1,
                "fixture premise: the milled source carries exactly the Anger static"
            );
        }

        mark_layers_full(&mut state);
        evaluate_layers(&mut state);
        assert!(
            state.objects[&bear].has_keyword(&Keyword::Haste),
            "precondition: Anger in the graveyard with a Mountain grants Haste"
        );
        assert!(!state.layers_dirty.is_dirty());

        let mut events = Vec::new();
        let _ = move_object(
            &mut state,
            ZoneMoveRequest::effect(anger, Zone::Battlefield, source),
            &mut events,
        );

        assert_eq!(state.objects[&anger].zone, Zone::Battlefield);
        assert!(
            matches!(state.layers_dirty, LayersDirty::Full),
            "reanimating a graveyard-functioning static's source must force a full \
             re-evaluation via the per-object zone-of-function term, got {:?}",
            state.layers_dirty
        );
        flush_layers(&mut state);
        assert!(
            !state.objects[&bear].has_keyword(&Keyword::Haste),
            "once Anger leaves the graveyard its grant must lapse for pre-existing recipients"
        );
    }
}

#[cfg(test)]
mod face_down_entry_referent_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::FaceDownProfile;
    use crate::types::identifiers::CardId;
    use crate::types::player::PlayerId;

    /// CR 608.2c: the shared CR 708.3 helper installs characteristics and
    /// NOTHING else. It is reached by every face-down path, including the
    /// face-down CAST in `casting.rs` (where the object is on the stack and has
    /// produced no permanent to name) and that module's two cast SIMULATIONS,
    /// so a publish here would be a write no instruction asked for.
    ///
    /// The referent is published at the delivery instead, from the intent the
    /// REQUEST carried — see `ChainReferentIntent`. What this row nails down is
    /// the negative: no caller of this helper can publish by reaching it.
    ///
    /// It does NOT prove the positive. That is the integration suite's job
    /// (`manifest_dread_that_creature_anaphor`), which drives the synchronous
    /// manifest, the two-card continuation and the accept/decline resume through
    /// the production pipeline.
    #[test]
    fn the_shared_face_down_helper_publishes_no_referent_from_any_zone() {
        for zone in [Zone::Battlefield, Zone::Stack] {
            let mut state = GameState::new_two_player(7);
            let player = PlayerId(0);
            let id = create_object(&mut state, CardId(1), player, "Entrant".to_string(), zone);
            let before = vec![ObjectId(999)];
            state.last_created_token_ids = before.clone();

            apply_face_down_entry_profile(&mut state, id, &FaceDownProfile::vanilla_2_2());

            assert_eq!(
                state.last_created_token_ids, before,
                "the characteristics helper must not touch the referent slot (zone {zone:?})"
            );
        }
    }
}

#[cfg(test)]
mod exiling_player_record_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{Effect, ResolvedAbility, TargetFilter, TargetRef};
    use crate::types::identifiers::CardId;

    /// A card already in exile that P1 exiled.
    fn card_p1_exiled(state: &mut GameState) -> ObjectId {
        let card = create_object(
            state,
            CardId(1),
            PlayerId(0),
            "Exiled Card".to_string(),
            Zone::Exile,
        );
        state.objects.get_mut(&card).unwrap().exiled_by = Some(PlayerId(1));
        card
    }

    /// CR 400.8 + CR 406.6: exiling an object that is already in exile makes a
    /// new object that has just been exiled; the delivery records the player
    /// who performed this exile, replacing the old record.
    #[test]
    fn re_exiling_an_exiled_card_records_the_new_performer() {
        let mut state = GameState::new_two_player(42);
        let card = card_p1_exiled(&mut state);
        let mut events = Vec::new();

        move_object(
            &mut state,
            ZoneMoveRequest::effect(card, Zone::Exile, ObjectId(100))
                .actors(MoveActors::performer_and_owner(PlayerId(0))),
            &mut events,
        );

        assert_eq!(state.objects[&card].zone, Zone::Exile);
        assert_eq!(state.objects[&card].exiled_by, Some(PlayerId(0)));
    }

    /// CR 400.7 + CR 400.8: a re-exile no player performs leaves the new object
    /// with no exiling player — never the previous object's record.
    #[test]
    fn re_exile_without_performer_clears_the_old_record() {
        let mut state = GameState::new_two_player(42);
        let card = card_p1_exiled(&mut state);
        let mut events = Vec::new();

        move_object(
            &mut state,
            ZoneMoveRequest::effect(card, Zone::Exile, ObjectId(100)),
            &mut events,
        );

        assert_eq!(state.objects[&card].zone, Zone::Exile);
        assert_eq!(state.objects[&card].exiled_by, None);
    }

    /// CR 608.2c + CR 400.8 + CR 406.6: the shared `ChangeZone` resolver
    /// delivers through the pipeline with its controller as the performer, so
    /// an exile-to-exile `ChangeZone` records the controller.
    #[test]
    fn change_zone_exile_to_exile_records_its_controller() {
        let mut state = GameState::new_two_player(42);
        let card = card_p1_exiled(&mut state);
        let ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Exile),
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
            vec![TargetRef::Object(card)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        crate::game::effects::change_zone::resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&card].zone, Zone::Exile);
        assert_eq!(state.objects[&card].exiled_by, Some(PlayerId(0)));
    }
}

#[cfg(test)]
mod hand_entry_receiver_tests {
    use super::*;
    use crate::game::engine::apply_as_current;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, ReplacementDefinition, ReplacementMode, TargetFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::format::FormatConfig;
    use crate::types::identifiers::CardId;
    use crate::types::replacements::ReplacementEvent;
    use crate::types::resolved_commands::ResolvedRulesCommand;

    const P0: PlayerId = PlayerId(0);
    const P1: PlayerId = PlayerId(1);

    fn dandan() -> GameState {
        GameState::new(FormatConfig::dandan(), 2, 42)
    }

    fn card_in(state: &mut GameState, id: u64, owner: PlayerId, zone: Zone) -> ObjectId {
        create_object(state, CardId(id), owner, format!("Card {id}"), zone)
    }

    fn take(state: &mut GameState, card: ObjectId, taker: PlayerId) {
        let request = ZoneMoveRequest::effect(card, Zone::Hand, ObjectId(100))
            .actors(MoveActors::performer_and_owner(taker));
        move_object(state, request, &mut Vec::new());
    }

    fn assert_in_hand_of(state: &GameState, card: ObjectId, seat: PlayerId) {
        assert!(
            state.players[seat.0 as usize].hand.contains(&card),
            "{card:?}"
        );
        assert!(state.players[1 - seat.0 as usize].hand.is_empty());
        assert_eq!(state.objects[&card].owner, seat);
        assert_eq!(state.objects[&card].controller, seat);
    }

    fn rebound_owners(state: &GameState) -> Vec<Option<PlayerId>> {
        state
            .resolved_rules_journal
            .entries()
            .iter()
            .filter_map(|entry| match entry.command.as_ref()? {
                ResolvedRulesCommand::ZoneChange(command) => Some(command.rebound_from),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_format_without_shared_zones_does_not_rebind() {
        let mut standard = GameState::new_two_player(42);
        let card = card_in(&mut standard, 1, P0, Zone::Library);
        take(&mut standard, card, P1);
        assert_in_hand_of(&standard, card, P0);

        let mut shared = dandan();
        let card = card_in(&mut shared, 1, P0, Zone::Library);
        take(&mut shared, card, P1);
        assert_in_hand_of(&shared, card, P1);
        assert_eq!(rebound_owners(&shared), vec![Some(P0)]);
    }

    #[test]
    fn a_card_leaving_a_per_seat_zone_keeps_its_owner() {
        let mut state = dandan();
        let creature = card_in(&mut state, 1, P1, Zone::Battlefield);
        state.objects.get_mut(&creature).unwrap().controller = P0;

        take(&mut state, creature, P0);

        assert_in_hand_of(&state, creature, P1);
        assert_eq!(rebound_owners(&state), vec![None]);
    }

    #[test]
    fn a_taker_who_already_owns_the_card_journals_no_rebind() {
        let mut state = dandan();
        let card = card_in(&mut state, 1, P0, Zone::Library);

        take(&mut state, card, P0);

        assert_in_hand_of(&state, card, P0);
        assert_eq!(rebound_owners(&state), vec![None]);
    }

    #[test]
    fn only_hand_from_a_shared_zone_casts_and_sourceless_battlefield_entries_rebind() {
        let mut state = dandan();
        let pile = card_in(&mut state, 1, P0, Zone::Library);
        let exiled = card_in(&mut state, 2, P0, Zone::Exile);
        let effect_source = Some(ObjectId(100));

        assert_eq!(
            entry_receiver(&state, pile, Zone::Hand, Some(P1), None),
            Some(P1)
        );
        assert_eq!(
            entry_receiver(&state, exiled, Zone::Stack, Some(P1), Some(exiled)),
            Some(P1)
        );
        assert_eq!(
            entry_receiver(&state, pile, Zone::Battlefield, Some(P1), None),
            Some(P1)
        );

        for to in [Zone::Library, Zone::Graveyard, Zone::Exile, Zone::Command] {
            assert_eq!(
                entry_receiver(&state, pile, to, Some(P1), None),
                None,
                "{to:?}"
            );
        }
        assert_eq!(
            entry_receiver(&state, exiled, Zone::Hand, Some(P1), None),
            None,
            "a Hand entry out of a per-seat zone"
        );
        assert_eq!(
            entry_receiver(&state, pile, Zone::Battlefield, Some(P1), effect_source),
            None,
            "an effect-placed permanent"
        );
        assert_eq!(entry_receiver(&state, pile, Zone::Stack, None, None), None);
        assert_eq!(
            entry_receiver(&state, pile, Zone::Stack, Some(P0), None),
            None
        );

        let mut standard = GameState::new_two_player(42);
        let theirs = card_in(&mut standard, 1, P0, Zone::Exile);
        assert_eq!(
            entry_receiver(&standard, theirs, Zone::Stack, Some(P1), Some(theirs)),
            None
        );
    }

    #[test]
    fn a_card_redirected_to_command_keeps_its_owner() {
        let mut state = dandan();
        let rebound = card_in(&mut state, 1, P0, Zone::Library);
        let attraction = card_in(&mut state, 2, P0, Zone::Library);
        state
            .objects
            .get_mut(&attraction)
            .unwrap()
            .card_types
            .subtypes
            .push("Attraction".to_string());

        take(&mut state, rebound, P1);
        take(&mut state, attraction, P1);

        assert_eq!(
            state.objects[&rebound].owner, P1,
            "reach: the control rebinds"
        );
        assert_eq!(state.objects[&attraction].zone, Zone::Command);
        assert_eq!(state.objects[&attraction].owner, P0);
        assert_eq!(rebound_owners(&state), vec![Some(P0)]);
    }

    /// Two P0-owned pile cards requested into P1's hand, each under an optional
    /// Hand-to-Exile redirect; returns the state parked on the first member.
    fn paused_batch() -> (GameState, ObjectId, ObjectId) {
        let mut state = dandan();
        let first = card_in(&mut state, 1, P0, Zone::Library);
        let second = card_in(&mut state, 2, P0, Zone::Library);
        let source = card_in(&mut state, 90001, P0, Zone::Battlefield);
        state
            .objects
            .get_mut(&source)
            .unwrap()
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
                    .destination_zone(Zone::Hand),
            );
        let requests = vec![
            ZoneMoveRequest::effect(first, Zone::Hand, first)
                .actors(MoveActors::performer_and_owner(P1)),
            ZoneMoveRequest::effect(second, Zone::Hand, second)
                .actors(MoveActors::performer_and_owner(P1)),
        ];
        assert!(matches!(
            move_objects_simultaneously(&mut state, requests, &mut Vec::new()),
            SimultaneousMoveResult::NeedsChoice(owner)
                if state.active_batch_delivery().is_some_and(|pending|
                    pending.logical_zone_change_group.logical_group_id == owner.0.group())
        ));
        (state, first, second)
    }

    fn choose(state: &mut GameState, index: usize) {
        apply_as_current(state, GameAction::ChooseReplacement { index })
            .expect("replacement choice accepted");
    }

    #[test]
    fn the_taker_survives_a_serialized_pause_and_a_redirect_clears_the_rebind() {
        let (state, first, second) = paused_batch();
        let mut state: GameState =
            serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();

        choose(&mut state, 0);
        choose(&mut state, 1);

        assert_eq!(state.objects[&first].zone, Zone::Exile);
        assert_eq!(
            state.objects[&first].owner, P0,
            "the redirect left the pile owner alone"
        );
        assert_eq!(
            state.objects[&first].exiled_by,
            Some(P1),
            "a redirected Hand request keeps the taker as the exiling player"
        );
        assert_in_hand_of(&state, second, P1);
    }

    /// A battlefield object whose replacement redirects every move into
    /// exile to the hand instead. Synthetic: no printed card redirects an
    /// exile to a hand; the nearest printed redirects go the other way (Rest
    /// in Peace, Dauthi Voidwalker).
    fn exile_to_hand_redirect(state: &mut GameState, mode: ReplacementMode) {
        let source = card_in(state, 90002, P0, Zone::Battlefield);
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .mode(mode)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::ChangeZone {
                            actor: crate::types::ability::LibraryInstructionActor::Controller,
                            library_shuffle: Default::default(),
                            origin: None,
                            destination: Zone::Hand,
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
                    .destination_zone(Zone::Exile),
            );
    }

    /// CR 614.6 ("A modified event occurs instead"): an exile requested with a
    /// performer and, explicitly, no ownership input (the search-found
    /// deliveries) that a replacement redirects to the hand goes to the
    /// card's owner and stays theirs. The performer is not read as the
    /// `ActorOwns` input.
    ///
    /// Revert sensitivity: reading `ownership_actor.or(performed_by)` at
    /// delivery sends the P0-owned card to P1's hand, owned by P1.
    #[test]
    fn a_redirected_exile_with_no_ownership_input_keeps_the_owner() {
        let mut state = dandan();
        let card = card_in(&mut state, 1, P0, Zone::Library);
        exile_to_hand_redirect(&mut state, ReplacementMode::Mandatory);

        let request =
            ZoneMoveRequest::effect(card, Zone::Exile, ObjectId(100)).actors(MoveActors {
                performed_by: Some(P1),
                ownership_actor: None,
            });
        move_object(&mut state, request, &mut Vec::new());

        // Reach-guard: the redirect applied.
        assert_eq!(state.objects[&card].zone, Zone::Hand);
        assert_in_hand_of(&state, card, P0);
        assert_eq!(rebound_owners(&state), vec![None]);
    }

    /// The same redirected exile parked on an optional replacement survives a
    /// save: the explicit "no player" input is serialized, so the resumed
    /// delivery still leaves the card with its owner.
    #[test]
    fn a_parked_redirected_exile_keeps_no_ownership_input_across_a_save() {
        let mut state = dandan();
        let first = card_in(&mut state, 1, P0, Zone::Library);
        let second = card_in(&mut state, 2, P0, Zone::Library);
        exile_to_hand_redirect(&mut state, ReplacementMode::Optional { decline: None });
        let requests = [first, second]
            .into_iter()
            .map(|card| {
                ZoneMoveRequest::effect(card, Zone::Exile, card).actors(MoveActors {
                    performed_by: Some(P1),
                    ownership_actor: None,
                })
            })
            .collect();
        assert!(matches!(
            move_objects_simultaneously(&mut state, requests, &mut Vec::new()),
            SimultaneousMoveResult::NeedsChoice(_)
        ));
        let mut state: GameState =
            serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();

        choose(&mut state, 0);
        choose(&mut state, 1);

        assert_in_hand_of(&state, first, P0);
        assert_eq!(state.objects[&second].zone, Zone::Exile);
        assert_eq!(
            state.objects[&second].exiled_by,
            Some(P1),
            "the declined member is exiled by its performer"
        );
        assert_eq!(state.objects[&second].owner, P0);
    }

    /// A save written before the separate ownership input existed recorded the
    /// taker once, in `performed_by`, on the parked move and on the paused
    /// event. Stripping `ownership_actor` from a current save reproduces that
    /// shape (synthetic: not a deployed writer's bytes); the resumed delivery
    /// still gives both cards to the taker, as that writer's reader did.
    #[test]
    fn a_save_without_the_ownership_input_reads_its_recorded_performer() {
        fn strip(value: &mut serde_json::Value) -> usize {
            match value {
                serde_json::Value::Object(object) => {
                    let removed = usize::from(object.remove("ownership_actor").is_some());
                    removed + object.values_mut().map(strip).sum::<usize>()
                }
                serde_json::Value::Array(items) => items.iter_mut().map(strip).sum(),
                _ => 0,
            }
        }
        let (state, first, second) = paused_batch();
        let mut wire = serde_json::to_value(&state).unwrap();
        assert!(
            strip(&mut wire) >= 2,
            "the parked move and paused event carried it"
        );
        let mut state: GameState = serde_json::from_value(wire).unwrap();

        choose(&mut state, 1);
        choose(&mut state, 1);

        assert!(state.players[1].hand.contains(&first));
        assert!(state.players[1].hand.contains(&second));
        assert_eq!(rebound_owners(&state), vec![Some(P0), Some(P0)]);
    }

    #[test]
    fn declining_the_redirect_delivers_both_members_to_the_taker() {
        let (mut state, first, second) = paused_batch();

        choose(&mut state, 1);
        choose(&mut state, 1);

        assert!(state.players[1].hand.contains(&first));
        assert!(state.players[1].hand.contains(&second));
        assert_eq!(rebound_owners(&state), vec![Some(P0), Some(P0)]);
    }
}

#[cfg(test)]
mod staged_batch_tests {
    use super::*;
    use crate::game::effects::change_zone::{
        fold_physical_order_to_departures, open_owner_library_arrangement,
        submit_owner_library_order, submitted_owner_arrangements, OwnerArrangementInstruction,
        OwnerLibraryOrderProgress,
    };
    use crate::game::triggers::{
        collect_delayed_triggers_into_deferred, collect_triggers_into_deferred,
        filter_consumed_trigger_events, TriggerCollectionRequester,
    };
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, DelayedTriggerCondition, DigRestOrder, Effect, EffectKind,
        LibraryPosition, QuantityExpr, ResolvedAbility, ReturnResultId, TargetFilter,
        TriggerDefinition,
    };
    use crate::types::game_state::{
        BatchCompletion, ChangeZoneBatchTail, ChangeZoneCountPolicy, DelayedTrigger,
        DigDeliveryStage, ReturnResultOccurrenceId, StagedBatchMemberState, StagedDestroyOperation,
        StagedMemberOperation, ZoneMoveCompletion,
    };
    use crate::types::identifiers::CardId;
    use crate::types::keywords::Keyword;
    use crate::types::resolution::ResolutionStateWire;
    use crate::types::triggers::TriggerMode;

    #[test]
    fn staged_change_zone_keeps_delayed_leaves_trigger() {
        let mut state = GameState::new_two_player(42);
        let controller = PlayerId(0);
        let source = effect_source(&mut state);
        let members: Vec<_> = [1, 2]
            .into_iter()
            .map(|card| {
                create_object(
                    &mut state,
                    CardId(card),
                    controller,
                    format!("Departing member {card}"),
                    Zone::Battlefield,
                )
            })
            .collect();
        let gain = Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 1 },
            player: TargetFilter::Controller,
        };
        let observer = TriggerDefinition::new(TriggerMode::LeavesBattlefield)
            .valid_card(TargetFilter::Any)
            .execute(AbilityDefinition::new(AbilityKind::Spell, gain.clone()));
        let object = state.objects.get_mut(&source).unwrap();
        std::sync::Arc::make_mut(&mut object.base_trigger_definitions).push(observer);
        object.materialize_base_trigger_definitions();
        state.delayed_triggers.push(DelayedTrigger::new(
            DelayedTriggerCondition::WhenLeavesPlay {
                object_id: members[0],
            },
            Box::new(ResolvedAbility::new(gain, vec![], source, controller)),
            controller,
            source,
            true,
        ));

        let group = crate::game::triggers::allocate_logical_zone_change_group(
            &mut state,
            &ZoneChangeAnnouncement::all(&members, Zone::Exile),
        );
        let tail = ChangeZoneBatchTail {
            group_id: group.logical_group_id,
            effect_kind: EffectKind::ChangeZone,
            source_id: source,
            controller,
            destination: Zone::Exile,
            count: ChangeZoneCountPolicy::MassAllMembers,
            pending_return_result_producer: None,
            own_exile_links: crate::types::game_state::OwnExileLinkSettlement::Retain,
            entry_collector: Default::default(),
            arrangement: ChangeZoneArrangementPlan::OrdinaryDelivery,
        };
        let requests = members
            .iter()
            .map(|&id| ZoneMoveRequest::effect(id, Zone::Exile, source))
            .collect();
        let mut events = Vec::new();
        assert!(matches!(
            deliver_staged_change_zone_batch(&mut state, requests, group, tail, None, &mut events),
            StagedChangeZoneOutcome::Settled { .. }
        ));
        assert!(members
            .iter()
            .all(|id| state.objects[id].zone == Zone::Exile));
        // CR 603.2c: the ordinary observer fires once for each departure,
        // and the subsequent priority scan must not collect either one again.
        assert_eq!(state.deferred_triggers.len(), 2);
        let ordinary_events = filter_consumed_trigger_events(
            &events,
            TriggerCollectionRequester::Ordinary,
            &state.consumed_before_priority_trigger_events,
        );
        collect_triggers_into_deferred(&mut state, &ordinary_events);
        assert_eq!(state.deferred_triggers.len(), 2, "no ordinary recollection");
        // CR 603.7b: the one-shot delayed trigger still sees its next event.
        let delayed_events = filter_consumed_trigger_events(
            &events,
            TriggerCollectionRequester::Delayed,
            &state.consumed_before_priority_trigger_events,
        );
        collect_delayed_triggers_into_deferred(&mut state, &delayed_events);
        assert_eq!(state.deferred_triggers.len(), 3);
        assert!(state.delayed_triggers.is_empty());
        collect_delayed_triggers_into_deferred(&mut state, &delayed_events);
        assert_eq!(
            state.deferred_triggers.len(),
            3,
            "the delayed trigger fires once"
        );
    }

    fn effect_source(state: &mut GameState) -> ObjectId {
        create_object(
            state,
            CardId(90_001),
            PlayerId(0),
            "Staged source".to_string(),
            Zone::Battlefield,
        )
    }

    /// CR 303.4g through the staged ChangeZone batch producer: an Aura entering
    /// the battlefield with no legal object or player to enchant is denied by the
    /// shared Aura-host seam (`deliver_replaced_zone_change_with_aura_host`), the
    /// same one the legacy mover uses. It "remains in its current zone, unless that
    /// zone is the stack", where it "is put into its owner's graveyard instead of
    /// entering the battlefield", while the batch's other member still enters.
    ///
    /// Removing the denial from the shared seam lets the Aura enter unattached
    /// here, which fails every assertion on the Aura below.
    #[test]
    fn staged_battlefield_entry_denies_an_unhosted_aura_by_its_origin() {
        use crate::types::ability::{TypeFilter, TypedFilter};
        use crate::types::card_type::CoreType;

        for (origin, expected) in [
            (Zone::Exile, Zone::Exile),
            (Zone::Graveyard, Zone::Graveyard),
            (Zone::Stack, Zone::Graveyard),
        ] {
            let mut state = GameState::new_two_player(7);
            let controller = PlayerId(0);
            let source = effect_source(&mut state);
            let aura = create_object(
                &mut state,
                CardId(90_301),
                controller,
                "Unhosted Aura".to_string(),
                origin,
            );
            {
                let obj = state.objects.get_mut(&aura).expect("just created");
                obj.card_types.core_types.push(CoreType::Enchantment);
                obj.card_types.subtypes.push("Aura".to_string());
                obj.base_card_types = obj.card_types.clone();
                obj.keywords
                    .push(Keyword::Enchant(TargetFilter::Typed(TypedFilter::new(
                        TypeFilter::Creature,
                    ))));
                obj.base_keywords = obj.keywords.clone();
            }
            let bear = create_object(
                &mut state,
                CardId(90_302),
                controller,
                "Entering Bear".to_string(),
                Zone::Exile,
            );
            {
                let obj = state.objects.get_mut(&bear).expect("just created");
                obj.card_types.core_types.push(CoreType::Creature);
                obj.base_card_types = obj.card_types.clone();
            }
            let members = [aura, bear];
            let group = crate::game::triggers::allocate_logical_zone_change_group(
                &mut state,
                &ZoneChangeAnnouncement::all(&members, Zone::Battlefield),
            );
            let tail = ChangeZoneBatchTail {
                group_id: group.logical_group_id,
                effect_kind: EffectKind::ChangeZone,
                source_id: source,
                controller,
                destination: Zone::Battlefield,
                count: ChangeZoneCountPolicy::MassAllMembers,
                pending_return_result_producer: None,
                own_exile_links: crate::types::game_state::OwnExileLinkSettlement::Retain,
                entry_collector: Default::default(),
                arrangement: ChangeZoneArrangementPlan::OrdinaryDelivery,
            };
            let requests = members
                .iter()
                .map(|&id| ZoneMoveRequest::effect(id, Zone::Battlefield, source))
                .collect();
            let mut events = Vec::new();
            assert!(
                matches!(
                    deliver_staged_change_zone_batch(
                        &mut state,
                        requests,
                        group,
                        tail,
                        None,
                        &mut events
                    ),
                    StagedChangeZoneOutcome::Settled { .. }
                ),
                "{origin:?}: the batch settles without a prompt"
            );
            assert_eq!(
                state.objects[&aura].zone, expected,
                "CR 303.4g: an unhosted Aura entering from {origin:?} ends in {expected:?}"
            );
            assert!(
                !state.battlefield.contains(&aura),
                "{origin:?}: the Aura never enters the battlefield"
            );
            assert!(
                !events.iter().any(|event| matches!(
                    event,
                    GameEvent::ZoneChanged {
                        object_id,
                        to: Zone::Battlefield,
                        ..
                    } if *object_id == aura
                )),
                "{origin:?}: nothing may observe the denied entry"
            );
            assert_eq!(
                state.objects[&bear].zone,
                Zone::Battlefield,
                "{origin:?}: the batch's other member still enters"
            );
        }
    }

    fn graveyard_card(state: &mut GameState, card: u64) -> ObjectId {
        create_object(
            state,
            CardId(card),
            PlayerId(0),
            format!("Staged card {card}"),
            Zone::Graveyard,
        )
    }

    fn library_card(state: &mut GameState, card: u64) -> ObjectId {
        let id = create_object(
            state,
            CardId(card),
            PlayerId(0),
            format!("Library card {card}"),
            Zone::Library,
        );
        if !state.players[0].library.contains(&id) {
            state.players[0].library.push_back(id);
        }
        id
    }

    fn staged_request(
        state: &GameState,
        id: ObjectId,
        destination: Zone,
        placement: Option<LibraryPosition>,
    ) -> PendingBatchZoneMoveRequest {
        let source = state
            .objects
            .values()
            .find(|object| object.name == "Staged source")
            .expect("fixture source")
            .id;
        let mut request = ZoneMoveRequest::effect(id, destination, source);
        if let Some(placement) = placement {
            request = request.at_library_position(placement);
        }
        request.into_pending()
    }

    fn approved_library_event(
        state: &GameState,
        id: ObjectId,
        position: LibraryPosition,
    ) -> ProposedEvent {
        let from = state.objects[&id].zone;
        let source = state
            .objects
            .values()
            .find(|object| object.name == "Staged source")
            .expect("fixture source")
            .id;
        let mut event = ProposedEvent::zone_change(id, from, Zone::Library, Some(source));
        if let ProposedEvent::ZoneChange {
            library_placement, ..
        } = &mut event
        {
            *library_placement = Some(Box::new(position));
        }
        event
    }

    fn staged_member(
        state: &GameState,
        id: ObjectId,
        approved: Option<ProposedEvent>,
        member_state: StagedBatchMemberState,
        request_destination: Zone,
        request_placement: Option<LibraryPosition>,
    ) -> StagedBatchMember {
        let object = &state.objects[&id];
        StagedBatchMember {
            announcement_index: 0,
            request: staged_request(state, id, request_destination, request_placement),
            identity: ObjectIncarnationRef::from_object(object),
            expected_origin: None,
            owner: object.owner,
            state: member_state,
            approved_event: approved,
            pending_outcome: None,
            terminal: None,
            operation: StagedMemberOperation::ZoneMove,
            approved_outer: None,
            approved_post_replacement: None,
            held_decision: None,
            blocked: false,
            merged_departure: None,
        }
    }

    fn take_owner(
        state: &mut GameState,
        group_id: LogicalZoneChangeGroupId,
    ) -> PendingBatchDeliveries {
        let owner = state
            .resolution_stack
            .take_active_batch_delivery()
            .expect("staged frame")
            .expect("staged owner");
        assert_eq!(owner.logical_zone_change_group.logical_group_id, group_id);
        owner
    }

    fn put_owner(state: &mut GameState, owner: PendingBatchDeliveries) {
        state
            .resolution_stack
            .park_batch_owner(owner)
            .expect("staged owner re-parks");
    }

    /// CR 616.1 + CR 101.4: put member `index` where the live scheduler leaves
    /// the member whose decision is published. The sweep has passed it (the
    /// cursor is the sweep position, past it), and the member being asked is
    /// named by identity in `asking`.
    fn make_asking(owner: &mut PendingBatchDeliveries, index: usize) {
        let staged = owner.staged.as_mut().expect("staged payload");
        staged.cursor = staged.cursor.max(index + 1);
        staged.asking = Some(staged.members[index].identity);
    }

    fn push_approved_staged(
        state: &mut GameState,
        members: Vec<StagedBatchMember>,
        stage: BatchDeliveryStage,
    ) -> LogicalZoneChangeGroupId {
        let announced: Vec<_> = members
            .iter()
            .map(|member| ZoneChangeAnnouncement {
                object_id: member.identity.object_id,
                to: member.request.destination,
            })
            .collect();
        let group = crate::game::triggers::allocate_logical_zone_change_group(state, &announced);
        let group_id = group.logical_group_id;
        let attempted = announced
            .into_iter()
            .map(|member| member.object_id)
            .collect();
        let mut members = members;
        for (index, member) in members.iter_mut().enumerate() {
            member.announcement_index = index as u32;
        }
        let requests: Vec<PendingBatchZoneMoveRequest> = members
            .iter()
            .filter(|member| member.state == StagedBatchMemberState::Unconsulted)
            .map(|member| member.request.clone())
            .collect();
        let remaining: Vec<ObjectId> = requests.iter().map(|request| request.object_id).collect();
        let cursor = if stage == BatchDeliveryStage::Approving {
            0
        } else {
            members.len()
        };
        let staged = StagedBatchDelivery {
            stage,
            cursor,
            members,
            arrangements: Vec::new(),
            arrangement_cursor: 0,
            population_devour_snapshot: None,
            asking: None,
            replacement_destructions: Vec::new(),
            destruction_member_index: None,
        };
        state.push_batch_delivery(PendingBatchDeliveries {
            library_reorder: None,
            component_delivery_parent: None,
            logical_zone_change_group: group,
            paused_current: None,
            remaining,
            destination: Zone::Library,
            source_id: None,
            enter_tapped: EtbTapState::Unspecified,
            exile_tracking: ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests,
            attempted,
            zone_change_record_start: state.zone_changes_this_turn.len(),
            deferred_events: Vec::new(),
            staged: Some(staged),
            pre_entry_battlefield: None,
        });
        group_id
    }

    /// CR 800.4a: surviving batch deliveries settle from their own
    /// event slice, never the unrelated departure events already in the caller.
    #[test]
    fn staged_departure_reconciliation_settles_survivor_events_without_departure_prefix() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let survivor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Survivor".into(),
            Zone::Battlefield,
        );
        let departed = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Departed".into(),
            Zone::Battlefield,
        );
        let group_id =
            replacement_origin_group(&mut state, &[survivor, departed], LibraryPosition::Bottom);
        let identity = ObjectIncarnationRef::from_object(&state.objects[&departed]);
        let owner = state.active_batch_delivery_mut().unwrap();
        owner
            .logical_zone_change_group
            .record_abandoned_by_player_left(identity)
            .unwrap();
        prune_staged_member_for_player_left(owner, identity);
        let staged = owner.staged.as_mut().unwrap();
        staged.cursor = staged.members.len();
        assert_eq!(staged.members[1].state, StagedBatchMemberState::Abandoned);
        let mut events = Vec::new();
        move_object(
            &mut state,
            ZoneMoveRequest::player_left_game(departed, Zone::Exile),
            &mut events,
        );
        let departure_prefix = events.clone();
        let result = reconcile_staged_batch_after_departure(&mut state, &mut events).unwrap();
        assert!(matches!(
            result,
            crate::game::engine_resolution_choices::DepartureSettlement::Settled
        ));
        assert_eq!(&events[..departure_prefix.len()], departure_prefix);
        let moves: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::ZoneChanged { object_id, to, .. } => Some((*object_id, *to)),
                _ => None,
            })
            .collect();
        assert_eq!(
            moves,
            vec![(departed, Zone::Exile), (survivor, Zone::Library)]
        );
        assert_eq!(
            state
                .library_of(PlayerId(0))
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![survivor]
        );
        assert!(
            state.resolution_stack.is_empty(),
            "group {group_id:?} must collect and retire"
        );
    }

    /// CR 401.4 + CR 730.3a: preserving ordinary numbered insertion must not
    /// discard a merged population's owner-submitted physical rank authority.
    #[test]
    fn staged_numbered_owner_arrangement_preserves_component_interleaving() {
        let mut scenario = crate::game::scenario::GameScenario::new();
        let player = PlayerId(0);
        scenario.with_library_top(player, &["L0", "L1", "L2"]);
        let host = scenario.add_creature(player, "Host", 2, 2).id();
        let rider = scenario.add_creature_to_hand(player, "Rider", 3, 3).id();
        let ordinary = scenario.add_creature(player, "Ordinary", 2, 2).id();
        let mut runner = scenario.build();
        let state = runner.state_mut();
        let original: Vec<_> = state.library_of(player).iter().copied().collect();
        let source = effect_source(state);
        crate::game::merge::merge_object_onto(
            state,
            rider,
            host,
            crate::game::merge::MergeSide::Bottom,
            &mut Vec::new(),
        );
        let position = LibraryPosition::NthFromTop { n: 3 };
        open_owner_library_arrangement(
            state,
            vec![(player, vec![host, ordinary])],
            None,
            source,
            position.clone(),
            false,
            None,
        );
        let instruction = OwnerArrangementInstruction {
            source_id: source,
            library_position: &position,
            track_exiled_by_source: false,
            duration: None,
        };
        let OwnerLibraryOrderProgress::Complete(batches) =
            submit_owner_library_order(state, player, None, &instruction, &[rider, ordinary, host])
        else {
            panic!("one owner's submitted order completes the arrangement");
        };
        let departures = fold_physical_order_to_departures(&batches);
        let seeds = submitted_owner_arrangements(batches, &position);
        let requests = departures
            .into_iter()
            .map(|id| {
                ZoneMoveRequest::effect(id, Zone::Library, source)
                    .at_library_position(position.clone())
            })
            .collect();
        state.waiting_for = WaitingFor::Priority { player };
        assert!(matches!(
            move_owner_arranged_batch_then(state, requests, seeds, None, None, &mut Vec::new()),
            BatchMoveResult::Done
        ));
        assert_eq!(
            state.library_of(player).iter().copied().collect::<Vec<_>>(),
            vec![original[0], original[1], rider, ordinary, host, original[2]]
        );
        assert!(state.resolution_stack.is_empty());
    }

    fn seeded_component_fixture(
        stage: BatchDeliveryStage,
    ) -> (GameState, ObjectId, ObjectId, ObjectId) {
        let mut state = GameState::new_two_player(42);
        let source = effect_source(&mut state);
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
        let ordinary = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Ordinary".into(),
            Zone::Battlefield,
        );
        let reqs: Vec<_> = [host, ordinary]
            .into_iter()
            .map(|id| {
                ZoneMoveRequest::effect(id, Zone::Library, source)
                    .at_library_position(LibraryPosition::Bottom)
            })
            .collect();
        let group = crate::game::triggers::allocate_logical_zone_change_group(
            &mut state,
            &ZoneChangeAnnouncement::all(&[host, ordinary], Zone::Library),
        );
        let departure = ObjectIncarnationRef::from_object(&state.objects[&host]);
        let entries = [rider, ordinary, host]
            .into_iter()
            .map(|id| {
                let mut entry = MassLibraryOrderMember::card(
                    ObjectIncarnationRef::from_object(&state.objects[&id]),
                    Zone::Battlefield,
                );
                if id != ordinary {
                    entry.departing_permanent = Some(departure);
                }
                entry
            })
            .collect();
        let seed = StagedLibraryArrangement {
            position: LibraryPosition::Bottom,
            batch: MassLibraryOrderBatch {
                owner: PlayerId(0),
                arranger: None,
                members: entries,
            },
            status: StagedArrangementStatus::Submitted,
        };
        let mut staged = new_staged_batch(&state, &reqs, vec![seed]);
        staged.stage = stage;
        if stage != BatchDeliveryStage::Approving {
            for member in &mut staged.members {
                member.state = StagedBatchMemberState::Approved;
                member.approved_event = Some(approved_library_event(
                    &state,
                    member.identity.object_id,
                    LibraryPosition::Bottom,
                ));
            }
        }
        let mut owner = new_staged_owner(&state, &reqs, group, staged, None);
        sync_staged_requests(&mut owner);
        put_owner(&mut state, owner);
        (state, host, rider, ordinary)
    }

    fn inherited_component_fixture() -> (GameState, ObjectId, ObjectId, ObjectId) {
        let (mut state, host, rider, ordinary) =
            seeded_component_fixture(BatchDeliveryStage::Delivering);
        let mut parent = state
            .resolution_stack
            .take_active_batch_delivery()
            .unwrap()
            .unwrap();
        let member = &parent.staged.as_ref().unwrap().members[0];
        let event = member.approved_event.clone().unwrap();
        parent.paused_current = Some(PendingZoneChangeDelivery::new(
            member.identity,
            event.clone(),
        ));
        let link = PendingComponentDeliveryParent {
            parent_group_id: parent.logical_zone_change_group.logical_group_id,
            member: member.identity,
            expected_event: event.clone(),
            inherited_arrangements: parent.staged.as_ref().unwrap().arrangements.clone(),
        };
        let reqs: Vec<_> = [host, rider]
            .into_iter()
            .map(|id| {
                ZoneMoveRequest::merged_component(
                    id,
                    Zone::Library,
                    Some(LibraryPosition::Bottom),
                    LibraryShuffleMode::PerObject,
                )
            })
            .collect();
        let group = crate::game::triggers::allocate_logical_zone_change_group(
            &mut state,
            &ZoneChangeAnnouncement::all(&[host, rider], Zone::Library),
        );
        let mut staged = new_staged_batch(&state, &reqs, link.inherited_arrangements.clone());
        staged.stage = BatchDeliveryStage::Delivering;
        for member in &mut staged.members {
            member.state = StagedBatchMemberState::Approved;
            member.approved_event = Some(approved_library_event(
                &state,
                member.identity.object_id,
                LibraryPosition::Bottom,
            ));
        }
        let mut child = new_staged_owner(&state, &reqs, group, staged, Some(link));
        sync_staged_requests(&mut child);
        put_owner(&mut state, parent);
        put_owner(&mut state, child);
        (state, host, rider, ordinary)
    }

    #[test]
    fn staged_validator_accepts_seeded_component_entries() {
        let (state, _, _, _) = seeded_component_fixture(BatchDeliveryStage::Arranging);
        state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .unwrap();
    }

    #[test]
    fn staged_validator_accepts_seeded_component_entries_while_approving() {
        let (state, host, _, _) = seeded_component_fixture(BatchDeliveryStage::Approving);
        let staged = state
            .active_batch_delivery()
            .unwrap()
            .staged
            .as_ref()
            .unwrap();
        let member = staged
            .members
            .iter()
            .find(|member| member.identity.object_id == host)
            .unwrap();
        assert_eq!(member.state, StagedBatchMemberState::Unconsulted);
        assert_eq!(member.approved_event, None);
        state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .unwrap();
    }

    #[test]
    fn staged_validator_rejects_seeded_component_entry_for_nonmember_departure_while_approving() {
        let (mut state, _, _, _) = seeded_component_fixture(BatchDeliveryStage::Approving);
        state
            .active_batch_delivery_mut()
            .unwrap()
            .staged
            .as_mut()
            .unwrap()
            .arrangements[0]
            .batch
            .members[0]
            .departing_permanent = Some(ObjectIncarnationRef::of(ObjectId(999), 0));
        assert!(state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .is_err());
    }

    #[test]
    fn staged_validator_rejects_uncovered_component_entry_once_arranging() {
        let (mut state, host, _, _) = seeded_component_fixture(BatchDeliveryStage::Arranging);
        let redirected = approved_library_event(&state, host, LibraryPosition::Top);
        state
            .active_batch_delivery_mut()
            .unwrap()
            .staged
            .as_mut()
            .unwrap()
            .members[0]
            .approved_event = Some(redirected);
        assert!(state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .is_err());
    }

    #[test]
    fn staged_validator_accepts_redirected_component_seed_until_outer_begin() {
        let (mut state, host, _, ordinary) =
            seeded_component_fixture(BatchDeliveryStage::Approving);
        let mut owner = state
            .resolution_stack
            .take_active_batch_delivery()
            .unwrap()
            .unwrap();
        let staged = owner.staged.as_mut().unwrap();
        staged.members[0].state = StagedBatchMemberState::Approved;
        staged.members[0].approved_event = Some(ProposedEvent::zone_change(
            host,
            Zone::Battlefield,
            Zone::Command,
            None,
        ));
        staged.cursor = 1;
        sync_staged_requests(&mut owner);
        owner.validate_staged().unwrap();
        let staged = owner.staged.as_mut().unwrap();
        staged.members[1].state = StagedBatchMemberState::Approved;
        staged.members[1].approved_event = Some(approved_library_event(
            &state,
            ordinary,
            LibraryPosition::Bottom,
        ));
        staged.cursor = 2;
        sync_staged_requests(&mut owner);
        begin_staged_arrangement(&state, &mut owner);
        owner.validate_staged().unwrap();
        assert_eq!(
            owner.staged.as_ref().unwrap().arrangements[0]
                .batch
                .members
                .iter()
                .map(|entry| entry.identity.object_id)
                .collect::<Vec<_>>(),
            vec![ordinary]
        );
    }

    #[test]
    fn staged_validator_accepts_inherited_component_arrangement() {
        let (state, _, _, _) = inherited_component_fixture();
        state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .unwrap();
        let wire = serde_json::to_string(&state).unwrap();
        let restored: GameState = serde_json::from_str(&wire).unwrap();
        assert_eq!(
            restored.active_batch_delivery().unwrap(),
            state.active_batch_delivery().unwrap()
        );
    }

    #[test]
    fn staged_validator_rejects_drifted_inherited_arrangement() {
        let (mut state, _, _, _) = inherited_component_fixture();
        // Change both child copies: only the parent's independent authority can catch this.
        let child = state.active_batch_delivery_mut().unwrap();
        child.staged.as_mut().unwrap().arrangements[0]
            .batch
            .members
            .swap(0, 1);
        child
            .component_delivery_parent
            .as_mut()
            .unwrap()
            .inherited_arrangements[0]
            .batch
            .members
            .swap(0, 1);
        assert!(state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .is_err());
    }

    #[test]
    fn staged_validator_rejects_foreign_entry_outside_inheritance() {
        let (mut state, _, _, ordinary) = seeded_component_fixture(BatchDeliveryStage::Arranging);
        let mut foreign = MassLibraryOrderMember::card(
            ObjectIncarnationRef::of(ObjectId(999), 0),
            Zone::Battlefield,
        );
        foreign.departing_permanent =
            Some(ObjectIncarnationRef::from_object(&state.objects[&ordinary]));
        state
            .active_batch_delivery_mut()
            .unwrap()
            .staged
            .as_mut()
            .unwrap()
            .arrangements[0]
            .batch
            .members
            .push(foreign);
        // Valid component coverage first, then remove that authority.
        state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .unwrap();
        state
            .active_batch_delivery_mut()
            .unwrap()
            .staged
            .as_mut()
            .unwrap()
            .arrangements[0]
            .batch
            .members
            .last_mut()
            .unwrap()
            .departing_permanent = None;
        assert!(state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .is_err());
    }

    #[test]
    fn component_detach_strips_inherited_foreign_entries() {
        let (mut state, host, rider, _) = inherited_component_fixture();
        let mut child = state
            .resolution_stack
            .take_active_batch_delivery()
            .unwrap()
            .unwrap();
        child.detach_component_parent();
        assert_eq!(child.component_delivery_parent, None);
        let group = &child.staged.as_ref().unwrap().arrangements[0];
        assert_eq!(group.status, StagedArrangementStatus::Submitted);
        assert_eq!(
            group
                .batch
                .members
                .iter()
                .map(|entry| entry.identity.object_id)
                .collect::<Vec<_>>(),
            vec![rider, host]
        );
        child.validate_staged().unwrap();
    }

    #[test]
    fn prune_inherited_entries_keeps_link_equality() {
        let (mut state, _, _, ordinary) = inherited_component_fixture();
        let mut child = state
            .resolution_stack
            .take_active_batch_delivery()
            .unwrap()
            .unwrap();
        let identity = ObjectIncarnationRef::from_object(&state.objects[&ordinary]);
        let parent = state.active_batch_delivery_mut().unwrap();
        prune_staged_member_for_player_left(parent, identity);
        child.prune_inherited_entries(&[identity]);
        assert_eq!(
            child
                .component_delivery_parent
                .as_ref()
                .unwrap()
                .inherited_arrangements,
            parent.staged.as_ref().unwrap().arrangements
        );
        assert_eq!(
            child.staged.as_ref().unwrap().arrangements,
            parent.staged.as_ref().unwrap().arrangements
        );
        put_owner(&mut state, child);
        state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .unwrap();
    }

    #[test]
    fn staged_approval_retains_every_member_before_any_move() {
        let mut state = GameState::new_two_player(42);
        let source = effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let b = graveyard_card(&mut state, 2);
        let reqs = vec![
            ZoneMoveRequest::effect(a, Zone::Library, source)
                .at_library_position(LibraryPosition::Bottom),
            ZoneMoveRequest::effect(b, Zone::Library, source)
                .at_library_position(LibraryPosition::Bottom),
        ];
        let group = crate::game::triggers::allocate_logical_zone_change_group(
            &mut state,
            &ZoneChangeAnnouncement::all(&[a, b], Zone::Library),
        );
        let group_id = group.logical_group_id;
        let staged = new_staged_batch(&state, &reqs, Vec::new());
        let owner = new_staged_owner(&state, &reqs, group, staged, None);
        state.resolution_stack.park_batch_owner(owner).unwrap();

        let mut events = Vec::new();
        let mut owner = take_owner(&mut state, group_id);
        assert_eq!(
            drive_staged_approval(
                &mut state,
                &mut owner,
                &mut events,
                &mut StagedApprovalRun::default()
            ),
            StagedConsult::Continue
        );
        put_owner(&mut state, owner);
        assert!(events.is_empty(), "approval must not deliver");
        assert_eq!(state.objects[&a].zone, Zone::Graveyard);
        assert_eq!(
            state
                .active_batch_delivery()
                .unwrap()
                .staged
                .as_ref()
                .unwrap()
                .members[0]
                .state,
            StagedBatchMemberState::Approved
        );

        let mut owner = take_owner(&mut state, group_id);
        assert_eq!(
            drive_staged_approval(
                &mut state,
                &mut owner,
                &mut events,
                &mut StagedApprovalRun::default()
            ),
            StagedConsult::Continue
        );
        put_owner(&mut state, owner);
        assert!(events.is_empty(), "approval must not deliver");
        assert_eq!(state.objects[&b].zone, Zone::Graveyard);

        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        put_owner(&mut state, owner);
        assert_eq!(
            state
                .active_batch_delivery()
                .unwrap()
                .staged
                .as_ref()
                .unwrap()
                .stage,
            BatchDeliveryStage::Delivering,
            "a request-origin group needs no prompt"
        );
        assert!(events.is_empty());

        let mut owner = take_owner(&mut state, group_id);
        assert_eq!(
            deliver_staged_members(&mut state, &mut owner, &mut events),
            StagedStop::Delivered
        );
        assert_eq!(state.objects[&a].zone, Zone::Library);
        assert_eq!(state.objects[&b].zone, Zone::Library);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::ZoneChanged { .. }))
                .count(),
            2,
            "delivery emits every move"
        );
    }

    fn replacement_origin_group(
        state: &mut GameState,
        cards: &[ObjectId],
        position: LibraryPosition,
    ) -> LogicalZoneChangeGroupId {
        let members = cards
            .iter()
            .map(|id| {
                staged_member(
                    state,
                    *id,
                    Some(approved_library_event(state, *id, position.clone())),
                    StagedBatchMemberState::Approved,
                    Zone::Graveyard,
                    None,
                )
            })
            .collect();
        push_approved_staged(state, members, BatchDeliveryStage::Approving)
    }

    fn arrangement_prompt(state: &GameState) -> (Vec<ObjectId>, usize) {
        match &state.waiting_for {
            WaitingFor::DigRestSplitChoice {
                cards, top_count, ..
            } => (cards.clone(), *top_count),
            other => panic!("expected a batch arrangement prompt, got {other:?}"),
        }
    }

    /// CR 401.7: a request-origin numbered block uses reverse announcement
    /// order without asking for another permutation.
    #[test]
    fn derived_nth_from_top_pair_matches_legacy_reverse_insertion() {
        for count in [0, 1, 3] {
            let mut state = GameState::new_two_player(42);
            effect_source(&mut state);
            let sentinels: Vec<_> = (0..count)
                .map(|index| library_card(&mut state, index + 10))
                .collect();
            let a = graveyard_card(&mut state, 1);
            let b = graveyard_card(&mut state, 2);
            let position = LibraryPosition::NthFromTop { n: 2 };
            let members = [a, b]
                .into_iter()
                .map(|id| {
                    staged_member(
                        &state,
                        id,
                        Some(approved_library_event(&state, id, position.clone())),
                        StagedBatchMemberState::Approved,
                        Zone::Library,
                        Some(position.clone()),
                    )
                })
                .collect();
            let group_id = push_approved_staged(&mut state, members, BatchDeliveryStage::Approving);
            let mut owner = take_owner(&mut state, group_id);
            begin_staged_arrangement(&state, &mut owner);
            let staged = owner.staged.as_ref().unwrap();
            assert_eq!(staged.stage, BatchDeliveryStage::Delivering);
            assert_eq!(staged.arrangements.len(), 1);
            assert_eq!(
                staged.arrangements[0].status,
                StagedArrangementStatus::Derived
            );
            assert_eq!(
                staged.arrangements[0]
                    .batch
                    .members
                    .iter()
                    .map(|member| member.identity.object_id)
                    .collect::<Vec<_>>(),
                [b, a]
            );
            owner.validate_staged().expect("numbered group validates");
            let mut missing_group = owner.clone();
            missing_group.staged.as_mut().unwrap().arrangements.clear();
            assert!(
                missing_group.validate_staged().is_err(),
                "a numbered approval must have its arrangement authority"
            );
            assert!(publish_next_staged_arrangement(&mut state, &mut owner).is_none());
            assert_eq!(
                deliver_staged_members(&mut state, &mut owner, &mut Vec::new()),
                StagedStop::Delivered
            );
            let mut expected = sentinels;
            let base = expected.len().min(1);
            expected.splice(base..base, [b, a]);
            assert_eq!(
                state
                    .library_of(PlayerId(0))
                    .iter()
                    .copied()
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    /// CR 401.7: an unprompted "just beneath the top X cards" pair keeps the
    /// sequential result (A then B leaves B above A) and clamps as one block
    /// at the bottom of a library shorter than X.
    #[test]
    fn derived_beneath_top_pair_keeps_sequential_order_and_short_library_clamp() {
        for count in [0, 1, 3] {
            let mut state = GameState::new_two_player(42);
            effect_source(&mut state);
            let sentinels: Vec<_> = (0..count)
                .map(|index| library_card(&mut state, index + 10))
                .collect();
            let a = graveyard_card(&mut state, 1);
            let b = graveyard_card(&mut state, 2);
            let position = LibraryPosition::BeneathTop {
                depth: crate::types::ability::QuantityExpr::Fixed { value: 1 },
            };
            let members = [a, b]
                .into_iter()
                .map(|id| {
                    staged_member(
                        &state,
                        id,
                        Some(approved_library_event(&state, id, position.clone())),
                        StagedBatchMemberState::Approved,
                        Zone::Library,
                        Some(position.clone()),
                    )
                })
                .collect();
            let group_id = push_approved_staged(&mut state, members, BatchDeliveryStage::Approving);
            let mut owner = take_owner(&mut state, group_id);
            begin_staged_arrangement(&state, &mut owner);
            let staged = owner.staged.as_ref().unwrap();
            assert_eq!(staged.stage, BatchDeliveryStage::Delivering);
            assert_eq!(staged.arrangements.len(), 1);
            assert_eq!(
                staged.arrangements[0].status,
                StagedArrangementStatus::Derived,
                "no owner permutation is offered"
            );
            owner
                .validate_staged()
                .expect("fixed-depth group validates");
            assert!(publish_next_staged_arrangement(&mut state, &mut owner).is_none());
            assert_eq!(
                deliver_staged_members(&mut state, &mut owner, &mut Vec::new()),
                StagedStop::Delivered
            );
            let mut expected = sentinels;
            let base = expected.len().min(1);
            expected.splice(base..base, [b, a]);
            assert_eq!(
                state
                    .library_of(PlayerId(0))
                    .iter()
                    .copied()
                    .collect::<Vec<_>>(),
                expected,
                "initial library length {count}"
            );
        }
    }

    #[test]
    fn nth_from_top_group_gated_off_for_library_origin_and_shared_library() {
        let nth = LibraryPosition::NthFromTop { n: 2 };
        for (origin, position, sibling_position, sibling_owner, expected_positions) in [
            (Zone::Library, nth.clone(), nth.clone(), PlayerId(0), vec![]),
            (
                Zone::Graveyard,
                nth.clone(),
                LibraryPosition::Top,
                PlayerId(0),
                vec![LibraryPosition::Top],
            ),
            (
                Zone::Graveyard,
                nth.clone(),
                LibraryPosition::Bottom,
                PlayerId(0),
                vec![LibraryPosition::Bottom],
            ),
            (
                Zone::Graveyard,
                nth.clone(),
                LibraryPosition::NthFromTop { n: 3 },
                PlayerId(0),
                vec![],
            ),
            (
                Zone::Graveyard,
                nth.clone(),
                LibraryPosition::Top,
                PlayerId(1),
                vec![nth, LibraryPosition::Top],
            ),
            // Top and Bottom remain independent, even for library origins.
            (
                Zone::Library,
                LibraryPosition::Top,
                LibraryPosition::Bottom,
                PlayerId(0),
                vec![LibraryPosition::Top, LibraryPosition::Bottom],
            ),
        ] {
            let mut state = GameState::new_two_player(42);
            effect_source(&mut state);
            let a = if origin == Zone::Library {
                library_card(&mut state, 1)
            } else {
                graveyard_card(&mut state, 1)
            };
            let b = create_object(
                &mut state,
                CardId(2),
                sibling_owner,
                "Sibling".into(),
                origin,
            );
            let members = [(a, position), (b, sibling_position)]
                .into_iter()
                .map(|(id, position)| {
                    staged_member(
                        &state,
                        id,
                        Some(approved_library_event(&state, id, position.clone())),
                        StagedBatchMemberState::Approved,
                        Zone::Library,
                        Some(position),
                    )
                })
                .collect();
            let group_id = push_approved_staged(&mut state, members, BatchDeliveryStage::Approving);
            let mut owner = take_owner(&mut state, group_id);
            begin_staged_arrangement(&state, &mut owner);
            assert_eq!(
                owner
                    .staged
                    .as_ref()
                    .unwrap()
                    .arrangements
                    .iter()
                    .map(|group| group.position.clone())
                    .collect::<Vec<_>>(),
                expected_positions
            );
            owner
                .validate_staged()
                .expect("producer and validator share the gate");
        }
    }

    /// CR 401.4: a Top group can reorder library-origin members around
    /// cross-zone arrivals that are already present, as in Doomsday.
    #[test]
    fn staged_arrangement_slot_top_group_tolerates_interleaved_library_origin_members() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let library_a = library_card(&mut state, 1);
        let library_c = library_card(&mut state, 2);
        let library_e = library_card(&mut state, 3);
        let graveyard_a = graveyard_card(&mut state, 4);
        let graveyard_b = graveyard_card(&mut state, 5);
        // Reverse announcement derives the measured final-order ranks:
        // [Library C, Graveyard A, Library E, Graveyard B, Library A].
        let members = [library_a, graveyard_b, library_e, graveyard_a, library_c]
            .into_iter()
            .map(|id| {
                staged_member(
                    &state,
                    id,
                    Some(approved_library_event(&state, id, LibraryPosition::Top)),
                    StagedBatchMemberState::Approved,
                    Zone::Library,
                    Some(LibraryPosition::Top),
                )
            })
            .collect();
        let group_id = push_approved_staged(&mut state, members, BatchDeliveryStage::Approving);
        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        // The two graveyard cards arrived in an earlier batch. The current
        // library reordering has not delivered any of its library-origin cards.
        zones::move_to_library_at_index(&mut state, graveyard_a, Some(0), &mut Vec::new());
        zones::move_to_library_at_index(&mut state, graveyard_b, Some(2), &mut Vec::new());
        zones::reorder_within_library(
            &mut state,
            PlayerId(0),
            &[graveyard_a, library_e, graveyard_b, library_a, library_c],
            Some(0),
        );
        assert_eq!(
            state
                .library_of(PlayerId(0))
                .iter()
                .position(|id| *id == graveyard_a),
            Some(0)
        );
        assert_eq!(
            state
                .library_of(PlayerId(0))
                .iter()
                .position(|id| *id == graveyard_b),
            Some(2)
        );
        let current = &owner.staged.as_ref().unwrap().members[4];
        let slot = staged_arrangement_slot(&state, &owner, current).expect("Top reorder slot");
        assert_eq!(slot, 0, "Library C goes before every present higher rank");
        zones::move_to_library_at_index(&mut state, library_c, Some(slot), &mut Vec::new());
        assert_eq!(
            state
                .library_of(PlayerId(0))
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            [library_c, graveyard_a, library_e, graveyard_b, library_a]
        );
    }

    /// CR 400.7 + CR 401.4: present cross-zone arrivals are recognized by
    /// incarnation, even before their own staged terminal has been recorded.
    #[test]
    fn nth_from_top_group_counts_present_positions_not_adjacent_ranks() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let l0 = library_card(&mut state, 10);
        let l1 = library_card(&mut state, 11);
        let a = graveyard_card(&mut state, 1);
        let b = graveyard_card(&mut state, 2);
        let c = graveyard_card(&mut state, 3);
        let position = LibraryPosition::NthFromTop { n: 2 };
        let members = [a, b, c]
            .into_iter()
            .map(|id| {
                staged_member(
                    &state,
                    id,
                    Some(approved_library_event(&state, id, position.clone())),
                    StagedBatchMemberState::Approved,
                    Zone::Library,
                    Some(position.clone()),
                )
            })
            .collect();
        let group_id = push_approved_staged(&mut state, members, BatchDeliveryStage::Approving);
        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        // Derived final order is [C, B, A]. Present ranks {0, 2} occupy
        // adjacent library positions, not adjacent final-order ranks.
        zones::move_to_library_at_index(&mut state, c, Some(1), &mut Vec::new());
        zones::move_to_library_at_index(&mut state, a, Some(2), &mut Vec::new());
        let member = &owner.staged.as_ref().unwrap().members[1];
        let slot = staged_arrangement_slot(&state, &owner, member).expect("numbered group slot");
        assert_eq!(slot, 2);
        zones::move_to_library_at_index(&mut state, b, Some(slot), &mut Vec::new());
        assert_eq!(
            state
                .library_of(PlayerId(0))
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            [l0, c, b, a, l1]
        );
    }

    #[test]
    fn staged_arrangement_submits_the_owner_permutation() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let p = library_card(&mut state, 10);
        let a = graveyard_card(&mut state, 1);
        let b = graveyard_card(&mut state, 2);
        let group_id = replacement_origin_group(&mut state, &[a, b], LibraryPosition::Top);
        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        assert_eq!(
            owner.staged.as_ref().unwrap().stage,
            BatchDeliveryStage::Arranging
        );
        assert!(publish_next_staged_arrangement(&mut state, &mut owner).is_some());
        put_owner(&mut state, owner);
        let (offered, top_count) = arrangement_prompt(&state);
        assert_eq!(offered, [a, b]);
        assert_eq!(top_count, 2);
        let wire = serde_json::to_value(&state).expect("arrangement pause serializes");
        state = serde_json::from_value(wire).expect("arrangement pause decodes");
        state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .expect("restored arrangement is valid before submitting");

        let mut events = Vec::new();
        submit_staged_batch_arrangement(
            &mut state,
            group_id,
            PlayerId(0),
            &offered,
            top_count,
            DigRestSplitScope::OrderOnly,
            &[b, a],
            &mut events,
        )
        .expect("a full permutation is legal");
        assert!(state.active_batch_delivery().is_none(), "the batch settles");
        let library: Vec<ObjectId> = state.players[0].library.iter().copied().collect();
        assert_eq!(
            library,
            [b, a, p],
            "the submitted order is the final top order"
        );
        assert!(
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::ZoneChanged { .. }))
                .count()
                == 2
        );
    }

    /// CR 101.4 + CR 401.4: the stored arrangement groups are APNAP-ordered, so the
    /// monotone cursor IS the publication order even when the populations were
    /// announced by a later seat first. Both nonidentity submissions then settle.
    #[test]
    fn arrangement_groups_store_and_publish_in_apnap_order() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        // Announced by P1 FIRST, then P0.
        let p1_a = create_object(
            &mut state,
            CardId(31),
            PlayerId(1),
            "P1 graveyard A".to_string(),
            Zone::Graveyard,
        );
        let p1_b = create_object(
            &mut state,
            CardId(32),
            PlayerId(1),
            "P1 graveyard B".to_string(),
            Zone::Graveyard,
        );
        let p0_a = graveyard_card(&mut state, 33);
        let p0_b = graveyard_card(&mut state, 34);
        let members = [p1_a, p1_b, p0_a, p0_b]
            .into_iter()
            .map(|id| {
                staged_member(
                    &state,
                    id,
                    Some(approved_library_event(&state, id, LibraryPosition::Bottom)),
                    StagedBatchMemberState::Approved,
                    Zone::Library,
                    None,
                )
            })
            .collect();
        let group_id = push_approved_staged(&mut state, members, BatchDeliveryStage::Approving);
        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        {
            let staged = owner.staged.as_ref().expect("staged payload");
            assert_eq!(staged.stage, BatchDeliveryStage::Arranging);
            let owners: Vec<PlayerId> = staged
                .arrangements
                .iter()
                .map(|arrangement| arrangement.batch.owner)
                .collect();
            assert_eq!(
                owners,
                vec![PlayerId(0), PlayerId(1)],
                "the active player is stored first even though P1 announced first"
            );
            let p1_order: Vec<ObjectId> = staged.arrangements[1]
                .batch
                .members
                .iter()
                .map(|member| member.identity.object_id)
                .collect();
            assert_eq!(
                p1_order,
                vec![p1_a, p1_b],
                "within-group announcement order is preserved"
            );
        }

        // The first publication is the AP's group, at the monotone cursor.
        assert!(publish_next_staged_arrangement(&mut state, &mut owner).is_some());
        assert!(
            matches!(&state.waiting_for, WaitingFor::DigRestSplitChoice { player, .. } if *player == PlayerId(0)),
            "the AP's arrangement is offered first, got {:?}",
            state.waiting_for
        );
        assert_eq!(owner.staged.as_ref().unwrap().arrangement_cursor, 0);
        put_owner(&mut state, owner);

        let (offered, top_count) = arrangement_prompt(&state);
        assert_eq!(offered, [p0_a, p0_b]);
        let mut events = Vec::new();
        submit_staged_batch_arrangement(
            &mut state,
            group_id,
            PlayerId(0),
            &offered,
            top_count,
            DigRestSplitScope::OrderOnly,
            &[p0_b, p0_a],
            &mut events,
        )
        .expect("the AP's nonidentity order is legal");

        // The next publication must be the NAP's still-awaiting group — a
        // submission never skips an earlier owner, and the cursor advanced by one.
        assert!(
            matches!(&state.waiting_for, WaitingFor::DigRestSplitChoice { player, .. } if *player == PlayerId(1)),
            "the NAP's arrangement follows, got {:?}",
            state.waiting_for
        );
        let (offered, top_count) = arrangement_prompt(&state);
        assert_eq!(offered, [p1_a, p1_b]);
        submit_staged_batch_arrangement(
            &mut state,
            group_id,
            PlayerId(1),
            &offered,
            top_count,
            DigRestSplitScope::OrderOnly,
            &[p1_b, p1_a],
            &mut events,
        )
        .expect("the NAP's nonidentity order is legal");

        assert!(
            state.active_batch_delivery().is_none(),
            "every group submitted, so the batch settles"
        );
        let p0_library: Vec<ObjectId> = state.library_of(PlayerId(0)).iter().copied().collect();
        let p1_library: Vec<ObjectId> = state.library_of(PlayerId(1)).iter().copied().collect();
        for (library, bottom, above) in [(&p0_library, p0_a, p0_b), (&p1_library, p1_a, p1_b)] {
            let bottom = library
                .iter()
                .position(|id| *id == bottom)
                .expect("card placed");
            let above = library
                .iter()
                .position(|id| *id == above)
                .expect("card placed");
            assert!(
                bottom > above,
                "each owner's submitted Bottom order is the delivered order"
            );
        }
    }

    #[test]
    fn staged_arrangement_rejects_every_invalid_submission_before_mutating() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let b = graveyard_card(&mut state, 2);
        let foreign = graveyard_card(&mut state, 3);
        let group_id = replacement_origin_group(&mut state, &[a, b], LibraryPosition::Bottom);
        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        assert!(publish_next_staged_arrangement(&mut state, &mut owner).is_some());
        put_owner(&mut state, owner);
        let (offered, top_count) = arrangement_prompt(&state);
        let mut events = Vec::new();
        for (arrangement, scope, owner) in [
            (vec![a], DigRestSplitScope::OrderOnly, PlayerId(0)),
            (vec![a, a], DigRestSplitScope::OrderOnly, PlayerId(0)),
            (vec![a, foreign], DigRestSplitScope::OrderOnly, PlayerId(0)),
            (
                vec![a, b],
                DigRestSplitScope::PartitionAndOrder,
                PlayerId(0),
            ),
            (vec![a, b], DigRestSplitScope::OrderOnly, PlayerId(1)),
        ] {
            assert!(
                submit_staged_batch_arrangement(
                    &mut state,
                    group_id,
                    owner,
                    &offered,
                    top_count,
                    scope,
                    &arrangement,
                    &mut events,
                )
                .is_err(),
                "invalid submission {arrangement:?}/{scope:?}/{owner:?}"
            );
        }
        assert!(
            state.active_batch_delivery().is_some(),
            "no mutation on rejection"
        );
        assert_eq!(
            state
                .active_batch_delivery()
                .unwrap()
                .staged
                .as_ref()
                .unwrap()
                .stage,
            BatchDeliveryStage::Arranging
        );
        assert_eq!(state.objects[&a].zone, Zone::Graveyard);
        assert!(events.is_empty());
    }

    #[test]
    fn singleton_and_empty_groups_never_prompt() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let group_id = replacement_origin_group(&mut state, &[a], LibraryPosition::Top);
        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        put_owner(&mut state, owner);
        let staged = state
            .active_batch_delivery()
            .unwrap()
            .staged
            .as_ref()
            .unwrap();
        assert_eq!(staged.arrangements.len(), 1);
        assert_eq!(
            staged.arrangements[0].status,
            StagedArrangementStatus::Derived
        );
        assert_eq!(staged.stage, BatchDeliveryStage::Delivering);
        let mut owner = take_owner(&mut state, group_id);
        assert!(publish_next_staged_arrangement(&mut state, &mut owner).is_none());
        put_owner(&mut state, owner);
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    #[test]
    fn finalize_moves_a_retained_outcome_only_without_a_live_child() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let b = graveyard_card(&mut state, 2);
        let member = staged_member(
            &state,
            a,
            Some(approved_library_event(&state, a, LibraryPosition::Bottom)),
            StagedBatchMemberState::Approved,
            Zone::Graveyard,
            None,
        );
        let mut sibling = staged_member(
            &state,
            b,
            Some(approved_library_event(&state, b, LibraryPosition::Bottom)),
            StagedBatchMemberState::Approved,
            Zone::Graveyard,
            None,
        );
        sibling.announcement_index = 1;
        let group = crate::game::triggers::allocate_logical_zone_change_group(
            &mut state,
            &ZoneChangeAnnouncement::all(&[a, b], Zone::Library),
        );
        let group_id = group.logical_group_id;
        let mut members = vec![member, sibling];
        members[0].state = StagedBatchMemberState::InnerConsulting;
        members[0].approved_event = None;
        members[0].pending_outcome = Some(StagedMemberOutcome::Prevented);
        // CR 616.1 + CR 101.4: the member whose decision is published is the
        // asking one, named by identity; the sweep cursor is already past it.
        let asking = Some(members[0].identity);
        let staged = StagedBatchDelivery {
            stage: BatchDeliveryStage::Approving,
            cursor: 1,
            members,
            arrangements: Vec::new(),
            arrangement_cursor: 0,
            population_devour_snapshot: None,
            asking,
            replacement_destructions: Vec::new(),
            destruction_member_index: None,
        };
        state.push_batch_delivery(PendingBatchDeliveries {
            library_reorder: None,
            component_delivery_parent: None,
            logical_zone_change_group: group,
            paused_current: None,
            remaining: Vec::new(),
            destination: Zone::Library,
            source_id: None,
            enter_tapped: EtbTapState::Unspecified,
            exile_tracking: ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: vec![a, b],
            zone_change_record_start: state.zone_changes_this_turn.len(),
            deferred_events: Vec::new(),
            staged: Some(staged),
            pre_entry_battlefield: None,
        });
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        assert!(finalize_staged_pending_outcome(&mut state, group_id));
        let staged = state
            .active_batch_delivery()
            .unwrap()
            .staged
            .as_ref()
            .unwrap();
        assert_eq!(staged.members[0].state, StagedBatchMemberState::Terminal);
        assert_eq!(
            staged.members[0].terminal,
            Some(ZoneMoveCompletion::Prevented)
        );
        assert_eq!(staged.cursor, 1);
        assert_eq!(
            staged.asking, None,
            "the finalized member is no longer asked"
        );
        assert!(
            state
                .active_batch_delivery()
                .unwrap()
                .logical_zone_change_group
                .terminal_outcomes
                .is_empty(),
            "the terminal is recorded only at settlement"
        );
    }

    fn member_stage_fixture(stage: BatchDeliveryStage) -> GameState {
        let mut state = GameState::new_two_player(42);
        let source = effect_source(&mut state);
        let members = (1..=3)
            .map(|card| {
                let id = create_object(
                    &mut state,
                    CardId(card),
                    PlayerId(0),
                    format!("Staged permanent {card}"),
                    Zone::Battlefield,
                );
                let mut member = staged_member(
                    &state,
                    id,
                    Some(ProposedEvent::zone_change(
                        id,
                        Zone::Battlefield,
                        Zone::Graveyard,
                        Some(source),
                    )),
                    StagedBatchMemberState::Approved,
                    Zone::Graveyard,
                    None,
                );
                member.operation = StagedMemberOperation::Destroy(StagedDestroyOperation {
                    source: Some(source),
                    cant_regenerate: false,
                    outer: StagedDestroyOuterApproval::Approved,
                });
                member
            })
            .collect();
        push_approved_staged(&mut state, members, stage);
        let owner = state.active_batch_delivery_mut().unwrap();
        let staged = owner.staged.as_mut().unwrap();
        staged.cursor = if stage == BatchDeliveryStage::Approving {
            for member in staged.members.iter_mut().skip(1) {
                set_fixture_member_state(member, StagedBatchMemberState::Unconsulted);
            }
            1
        } else {
            0
        };
        sync_staged_requests(owner);
        owner
            .validate_staged()
            .expect("the member-stage baseline is valid before mutation");
        state
    }

    fn set_fixture_member_state(member: &mut StagedBatchMember, state: StagedBatchMemberState) {
        member.state = state;
        member.approved_event = None;
        member.pending_outcome = None;
        member.terminal = None;
        if let StagedMemberOperation::Destroy(operation) = &mut member.operation {
            operation.outer = match state {
                StagedBatchMemberState::Unconsulted | StagedBatchMemberState::OuterConsulting => {
                    StagedDestroyOuterApproval::Unapproved
                }
                StagedBatchMemberState::InnerConsulting
                | StagedBatchMemberState::Approved
                | StagedBatchMemberState::PreventedWithChild
                | StagedBatchMemberState::Terminal
                | StagedBatchMemberState::Abandoned => StagedDestroyOuterApproval::Approved,
            };
        }
        match state {
            StagedBatchMemberState::Unconsulted
            | StagedBatchMemberState::OuterConsulting
            | StagedBatchMemberState::InnerConsulting
            | StagedBatchMemberState::Abandoned => {}
            StagedBatchMemberState::Approved => {
                member.approved_event = Some(ProposedEvent::zone_change(
                    member.identity.object_id,
                    Zone::Battlefield,
                    Zone::Graveyard,
                    None,
                ));
            }
            StagedBatchMemberState::PreventedWithChild => {
                member.pending_outcome = Some(StagedMemberOutcome::Prevented);
            }
            StagedBatchMemberState::Terminal => {
                member.terminal = Some(ZoneMoveCompletion::Prevented);
            }
        }
    }

    #[test]
    fn staged_transport_rejects_unfinished_consultations_outside_approval_cursor() {
        for stage in [
            BatchDeliveryStage::Approving,
            BatchDeliveryStage::Arranging,
            BatchDeliveryStage::Delivering,
        ] {
            for forbidden in [
                StagedBatchMemberState::OuterConsulting,
                StagedBatchMemberState::InnerConsulting,
                StagedBatchMemberState::PreventedWithChild,
                StagedBatchMemberState::Unconsulted,
            ] {
                // An unconsulted member behind the approval cursor is not
                // unfinished: the sweep consults it again (the row in
                // `staged_transport_checks_every_state_at_approval_cursor`).
                if stage == BatchDeliveryStage::Approving
                    && forbidden == StagedBatchMemberState::Unconsulted
                {
                    continue;
                }
                let mut state = member_stage_fixture(stage);
                let mut wire =
                    serde_json::to_value(ResolutionStateWire::from_game_state(state.clone()))
                        .expect("valid baseline serializes");
                let owner = state.active_batch_delivery_mut().unwrap();
                owner
                    .validate_staged()
                    .expect("control: completed non-positioned approvals are valid");
                let index = if stage == BatchDeliveryStage::Approving {
                    0
                } else {
                    1
                };
                set_fixture_member_state(
                    &mut owner.staged.as_mut().unwrap().members[index],
                    forbidden,
                );
                // Keep each member and its legacy projection coherent: only
                // the stage/cursor relation is malformed.
                sync_staged_requests(owner);
                let frames = wire["resolution_frames"]["frames"].as_array_mut().unwrap();
                let batch = frames
                    .iter_mut()
                    .find(|frame| frame["type"] == "BatchDelivery")
                    .unwrap();
                batch["data"] = serde_json::to_value(owner).unwrap();
                let error = match serde_json::from_value::<ResolutionStateWire>(wire) {
                    Ok(_) => panic!("{stage:?} accepted unfinished {forbidden:?}"),
                    Err(error) => error.to_string(),
                };
                let expected = match stage {
                    BatchDeliveryStage::Approving => {
                        "an unfinished staged consultation precedes the approval cursor"
                    }
                    BatchDeliveryStage::Arranging => {
                        "a staged member entered arrangement without a completed consultation"
                    }
                    BatchDeliveryStage::Delivering => {
                        "a staged member entered delivery without a final approval"
                    }
                };
                assert!(error.contains(expected), "{stage:?}/{forbidden:?}: {error}");
            }
        }
    }

    #[test]
    fn staged_transport_accepts_completed_members_and_terminal_or_abandoned_prefixes() {
        for stage in [
            BatchDeliveryStage::Approving,
            BatchDeliveryStage::Arranging,
            BatchDeliveryStage::Delivering,
        ] {
            for completed in [
                StagedBatchMemberState::Approved,
                StagedBatchMemberState::Terminal,
                StagedBatchMemberState::Abandoned,
            ] {
                let mut state = member_stage_fixture(stage);
                let owner = state.active_batch_delivery_mut().unwrap();
                let staged = owner.staged.as_mut().unwrap();
                let index = if stage == BatchDeliveryStage::Approving {
                    0
                } else if completed == StagedBatchMemberState::Approved {
                    1
                } else {
                    staged.cursor = 1;
                    0
                };
                set_fixture_member_state(&mut staged.members[index], completed);
                sync_staged_requests(owner);
                owner
                    .validate_staged()
                    .expect("completed state is legal at this stage and cursor");
                let wire = serde_json::to_value(&state).unwrap();
                let restored: GameState =
                    serde_json::from_value(wire).expect("completed member decodes");
                assert_eq!(
                    restored.active_batch_delivery().unwrap().staged,
                    state.active_batch_delivery().unwrap().staged,
                    "{stage:?}/{completed:?}"
                );
            }
        }
    }

    /// Where member 1 sits for one transport row: AT the approval cursor (the
    /// next member the sweep consults), or just BEHIND it, already consulted,
    /// optionally named as the asking member.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ApprovalPosition {
        AtCursor,
        BehindCursor { asking: bool },
    }

    /// Set member 1 of the Approving fixture to `current` at `position`, write
    /// the owner into the wire, and check that both the in-memory validator and
    /// the wire decoder accept the row exactly when `allowed` (else both refuse
    /// it with `expected`).
    fn assert_approval_position_row(
        current: StagedBatchMemberState,
        position: ApprovalPosition,
        allowed: bool,
        expected: &str,
    ) {
        let mut state = member_stage_fixture(BatchDeliveryStage::Approving);
        let mut wire = serde_json::to_value(ResolutionStateWire::from_game_state(state.clone()))
            .expect("valid baseline serializes");
        let owner = state.active_batch_delivery_mut().unwrap();
        set_fixture_member_state(&mut owner.staged.as_mut().unwrap().members[1], current);
        if let ApprovalPosition::BehindCursor { asking } = position {
            let staged = owner.staged.as_mut().unwrap();
            staged.cursor = 2;
            staged.asking = asking.then(|| staged.members[1].identity);
        }
        sync_staged_requests(owner);
        let frames = wire["resolution_frames"]["frames"].as_array_mut().unwrap();
        let batch = frames
            .iter_mut()
            .find(|frame| frame["type"] == "BatchDelivery")
            .unwrap();
        batch["data"] = serde_json::to_value(&*owner).unwrap();
        let decoded = serde_json::from_value::<ResolutionStateWire>(wire);
        if allowed {
            owner
                .validate_staged()
                .unwrap_or_else(|error| panic!("{current:?} at {position:?}: {error}"));
            let restored = decoded
                .unwrap_or_else(|error| panic!("{current:?} at {position:?} decodes: {error}"))
                .into_game_state();
            assert_eq!(
                restored
                    .active_batch_delivery()
                    .unwrap()
                    .staged
                    .as_ref()
                    .unwrap()
                    .members[1]
                    .state,
                current
            );
        } else {
            assert_eq!(
                owner.validate_staged().unwrap_err(),
                expected,
                "{current:?} at {position:?}"
            );
            let error = match decoded {
                Ok(_) => panic!("{position:?} accepted {current:?}"),
                Err(error) => error.to_string(),
            };
            assert!(
                error.contains(expected),
                "{current:?} at {position:?}: {error}"
            );
        }
    }

    /// CR 616.1 + CR 101.4: every member state, checked where a member is
    /// asked. The cursor is only the sweep position: the member at it is the
    /// next one to sweep (unconsulted or abandoned only), and a member whose
    /// consultation is unfinished sits behind it and must be the asking member
    /// (or hold its decision). Both positions are checked for every state;
    /// finished states stay refused at the cursor.
    #[test]
    fn staged_transport_checks_every_state_at_approval_cursor() {
        let follows = "a consulted staged member follows the approval cursor";
        for (current, allowed) in [
            (StagedBatchMemberState::Unconsulted, true),
            (StagedBatchMemberState::OuterConsulting, false),
            (StagedBatchMemberState::InnerConsulting, false),
            (StagedBatchMemberState::Approved, false),
            (StagedBatchMemberState::PreventedWithChild, false),
            (StagedBatchMemberState::Terminal, false),
            (StagedBatchMemberState::Abandoned, true),
        ] {
            assert_approval_position_row(current, ApprovalPosition::AtCursor, allowed, follows);
        }
        // Behind the cursor an unfinished consultation is valid exactly for
        // the asking member.
        let precedes = "an unfinished staged consultation precedes the approval cursor";
        for current in [
            StagedBatchMemberState::OuterConsulting,
            StagedBatchMemberState::InnerConsulting,
            StagedBatchMemberState::PreventedWithChild,
        ] {
            for asking in [true, false] {
                assert_approval_position_row(
                    current,
                    ApprovalPosition::BehindCursor { asking },
                    asking,
                    precedes,
                );
            }
        }
        // An unconsulted member behind the cursor waits on another member's
        // decision, or was put back by a departure and is consulted again
        // before anything is asked; abandonment can affect any slot.
        assert_approval_position_row(
            StagedBatchMemberState::Unconsulted,
            ApprovalPosition::BehindCursor { asking: false },
            true,
            precedes,
        );
        assert_approval_position_row(
            StagedBatchMemberState::Abandoned,
            ApprovalPosition::BehindCursor { asking: false },
            true,
            precedes,
        );
    }

    #[test]
    fn staged_transport_checks_every_state_after_approval_cursor() {
        for (state_after, allowed) in [
            (StagedBatchMemberState::Unconsulted, true),
            (StagedBatchMemberState::OuterConsulting, false),
            (StagedBatchMemberState::InnerConsulting, false),
            (StagedBatchMemberState::Approved, false),
            (StagedBatchMemberState::PreventedWithChild, false),
            (StagedBatchMemberState::Terminal, false),
            (StagedBatchMemberState::Abandoned, true),
        ] {
            let mut state = member_stage_fixture(BatchDeliveryStage::Approving);
            let mut wire =
                serde_json::to_value(ResolutionStateWire::from_game_state(state.clone()))
                    .expect("valid baseline serializes");
            let owner = state.active_batch_delivery_mut().unwrap();
            owner
                .validate_staged()
                .expect("control: unconsulted suffix is valid");
            set_fixture_member_state(&mut owner.staged.as_mut().unwrap().members[2], state_after);
            sync_staged_requests(owner);
            let frames = wire["resolution_frames"]["frames"].as_array_mut().unwrap();
            let batch = frames
                .iter_mut()
                .find(|frame| frame["type"] == "BatchDelivery")
                .unwrap();
            batch["data"] = serde_json::to_value(owner).unwrap();
            let decoded = serde_json::from_value::<ResolutionStateWire>(wire);
            if allowed {
                let restored = decoded
                    .expect("unconsulted or abandoned suffix decodes")
                    .into_game_state();
                assert_eq!(
                    restored
                        .active_batch_delivery()
                        .unwrap()
                        .staged
                        .as_ref()
                        .unwrap()
                        .members[2]
                        .state,
                    state_after
                );
            } else {
                let error = match decoded {
                    Ok(_) => panic!("approval suffix accepted {state_after:?}"),
                    Err(error) => error.to_string(),
                };
                assert!(
                    error.contains("a consulted staged member follows the approval cursor"),
                    "{state_after:?}: {error}"
                );
            }
        }
    }

    #[test]
    fn staged_transport_requires_destroy_outer_approval_for_inner_consultation() {
        for outer in [
            StagedDestroyOuterApproval::Approved,
            StagedDestroyOuterApproval::Unapproved,
        ] {
            let mut state = member_stage_fixture(BatchDeliveryStage::Approving);
            let mut wire =
                serde_json::to_value(ResolutionStateWire::from_game_state(state.clone()))
                    .expect("valid baseline serializes");
            let owner = state.active_batch_delivery_mut().unwrap();
            // CR 616.1 + CR 101.4: the inner-consulting member is the asking
            // one, which the sweep cursor has passed.
            {
                let staged = owner.staged.as_mut().unwrap();
                staged.cursor = 2;
                staged.asking = Some(staged.members[1].identity);
            }
            let member = &mut owner.staged.as_mut().unwrap().members[1];
            set_fixture_member_state(member, StagedBatchMemberState::InnerConsulting);
            let StagedMemberOperation::Destroy(operation) = &mut member.operation else {
                panic!("fixture member is a Destroy");
            };
            operation.outer = outer;
            sync_staged_requests(owner);
            let frames = wire["resolution_frames"]["frames"].as_array_mut().unwrap();
            let batch = frames
                .iter_mut()
                .find(|frame| frame["type"] == "BatchDelivery")
                .unwrap();
            batch["data"] = serde_json::to_value(&*owner).unwrap();
            let decoded = serde_json::from_value::<ResolutionStateWire>(wire);
            match outer {
                StagedDestroyOuterApproval::Approved => {
                    owner
                        .validate_staged()
                        .expect("outer approval permits the inner consult");
                    let restored = decoded
                        .expect("approved inner consult decodes")
                        .into_game_state();
                    assert_eq!(
                        restored.active_batch_delivery().unwrap().staged,
                        owner.staged
                    );
                }
                StagedDestroyOuterApproval::Unapproved => {
                    let expected = "an inner-consulting destroy member has no outer approval";
                    assert_eq!(owner.validate_staged().unwrap_err(), expected);
                    let error = match decoded {
                        Ok(_) => panic!("inner Destroy consult accepted an unapproved outer event"),
                        Err(error) => error.to_string(),
                    };
                    assert!(error.contains(expected), "{error}");
                }
            }
        }
    }

    #[test]
    fn staged_transport_rejects_undelivered_member_before_arranging_or_delivering_cursor() {
        for stage in [
            BatchDeliveryStage::Arranging,
            BatchDeliveryStage::Delivering,
        ] {
            let mut state = GameState::new_two_player(42);
            effect_source(&mut state);
            let a = graveyard_card(&mut state, 1);
            let b = graveyard_card(&mut state, 2);
            let group = replacement_origin_group(&mut state, &[a, b], LibraryPosition::Top);
            let mut owner = take_owner(&mut state, group);
            begin_staged_arrangement(&state, &mut owner);
            if stage == BatchDeliveryStage::Arranging {
                assert!(publish_next_staged_arrangement(&mut state, &mut owner).is_some());
            } else {
                let staged = owner.staged.as_mut().unwrap();
                staged.stage = stage;
                for arrangement in &mut staged.arrangements {
                    arrangement.status = StagedArrangementStatus::Submitted;
                }
            }
            owner
                .validate_staged()
                .expect("cursor at the first undelivered member is valid");
            put_owner(&mut state, owner);
            let mut wire = serde_json::to_value(ResolutionStateWire::from_game_state(state))
                .expect("valid cursor serializes");
            serde_json::from_value::<ResolutionStateWire>(wire.clone())
                .expect("control: the first undelivered member decodes");
            let frames = wire["resolution_frames"]["frames"]
                .as_array_mut()
                .expect("typed frames");
            let batch = frames
                .iter_mut()
                .find(|frame| frame["type"] == "BatchDelivery")
                .expect("the wire contains its staged batch");
            batch["data"]["staged"]["cursor"] = serde_json::json!(2);
            let error = match serde_json::from_value::<ResolutionStateWire>(wire) {
                Ok(_) => panic!("{stage:?}: an undelivered member was skipped at decode"),
                Err(error) => error,
            };
            assert!(
                error
                    .to_string()
                    .contains("an undelivered staged member precedes the delivery cursor"),
                "{stage:?}: {error}"
            );
        }
    }

    #[test]
    fn staged_arranging_concession_abandoned_prefix_round_trips_and_resumes() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let sentinel = library_card(&mut state, 10);
        let departed = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Departed".into(),
            Zone::Graveyard,
        );
        let a = graveyard_card(&mut state, 1);
        let b = graveyard_card(&mut state, 2);
        let group = replacement_origin_group(&mut state, &[departed, a, b], LibraryPosition::Top);
        let mut owner = take_owner(&mut state, group);
        begin_staged_arrangement(&state, &mut owner);
        let identity = owner.staged.as_ref().unwrap().members[0].identity;
        owner
            .logical_zone_change_group
            .record_abandoned_by_player_left(identity)
            .unwrap();
        prune_staged_member_for_player_left(&mut owner, identity);
        let staged = owner.staged.as_ref().unwrap();
        assert_eq!(staged.stage, BatchDeliveryStage::Arranging);
        assert_eq!(staged.cursor, 1);
        assert_eq!(staged.members[0].state, StagedBatchMemberState::Abandoned);
        owner
            .validate_staged()
            .expect("concession may advance over an abandoned prefix");
        let mut events = Vec::new();
        move_object(
            &mut state,
            ZoneMoveRequest::player_left_game(departed, Zone::Exile),
            &mut events,
        );
        assert!(publish_next_staged_arrangement(&mut state, &mut owner).is_some());
        put_owner(&mut state, owner);
        let wire = serde_json::to_value(&state).expect("abandoned prefix serializes");
        let mut restored: GameState =
            serde_json::from_value(wire).expect("abandoned prefix decodes");
        restored
            .resolution_stack
            .validate_at_rest(&restored.waiting_for)
            .expect("concession prefix remains valid after restore");
        let (offered, top_count) = arrangement_prompt(&restored);
        assert_eq!(offered, [a, b]);
        submit_staged_batch_arrangement(
            &mut restored,
            group,
            PlayerId(0),
            &offered,
            top_count,
            DigRestSplitScope::OrderOnly,
            &[b, a],
            &mut events,
        )
        .expect("surviving members resume after the abandoned prefix");
        assert_eq!(restored.objects[&departed].zone, Zone::Exile);
        assert_eq!(
            restored.players[0]
                .library
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            [b, a, sentinel]
        );
        assert!(restored.active_batch_delivery().is_none());
        assert!(restored.stack.is_empty());
        assert!(restored.resolution_stack.is_empty());
    }

    #[test]
    fn staged_transport_round_trips_every_stage() {
        for operation in [
            StagedMemberOperation::ZoneMove,
            StagedMemberOperation::Destroy(StagedDestroyOperation {
                source: Some(ObjectId(999)),
                cant_regenerate: false,
                outer: StagedDestroyOuterApproval::Unapproved,
            }),
        ] {
            for stage in [
                BatchDeliveryStage::Approving,
                BatchDeliveryStage::Arranging,
                BatchDeliveryStage::Delivering,
            ] {
                let mut state = GameState::new_two_player(42);
                effect_source(&mut state);
                let a = graveyard_card(&mut state, 1);
                let member = staged_member(
                    &state,
                    a,
                    Some(approved_library_event(&state, a, LibraryPosition::Bottom)),
                    StagedBatchMemberState::Approved,
                    Zone::Graveyard,
                    None,
                );
                let mut member = member;
                member.operation = match (operation, stage) {
                    (
                        StagedMemberOperation::Destroy(operation),
                        BatchDeliveryStage::Arranging | BatchDeliveryStage::Delivering,
                    ) => StagedMemberOperation::Destroy(StagedDestroyOperation {
                        outer: StagedDestroyOuterApproval::Approved,
                        ..operation
                    }),
                    (operation, _) => operation,
                };
                match stage {
                    BatchDeliveryStage::Approving => {
                        member.state = StagedBatchMemberState::Unconsulted;
                        member.approved_event = None;
                    }
                    // A Delivering payload whose cursor is at the end has already
                    // delivered every member, so each carries its terminal. An
                    // `Approved` member behind the delivery cursor is the malformed
                    // shape the staged validator rejects.
                    BatchDeliveryStage::Delivering => {
                        member.state = StagedBatchMemberState::Terminal;
                        member.terminal = Some(ZoneMoveCompletion::Moved);
                    }
                    BatchDeliveryStage::Arranging => {}
                }
                let group_id = push_approved_staged(&mut state, vec![member], stage);
                if stage != BatchDeliveryStage::Approving {
                    let mut owner = take_owner(&mut state, group_id);
                    begin_staged_arrangement(&state, &mut owner);
                    let staged = owner.staged.as_mut().unwrap();
                    staged.stage = stage;
                    staged.cursor = match stage {
                        BatchDeliveryStage::Delivering => staged.members.len(),
                        BatchDeliveryStage::Approving | BatchDeliveryStage::Arranging => 0,
                    };
                    put_owner(&mut state, owner);
                }
                let before = state.active_batch_delivery().unwrap().staged.clone();
                let wire = serde_json::to_value(&state).expect("state serializes");
                let restored: GameState = serde_json::from_value(wire).expect("state decodes");
                let frame = restored
                    .active_batch_delivery()
                    .expect("the staged owner survives the round trip");
                assert_eq!(
                    frame.staged, before,
                    "stage, cursor, members and approvals survive {stage:?}"
                );
                assert_eq!(frame.logical_zone_change_group.logical_group_id, group_id);
            }
        }
    }

    #[test]
    fn staged_validator_rejects_duplicate_owner_position_groups() {
        for position in [
            LibraryPosition::Top,
            LibraryPosition::Bottom,
            LibraryPosition::NthFromTop { n: 2 },
        ] {
            let mut state = GameState::new_two_player(42);
            effect_source(&mut state);
            let a = graveyard_card(&mut state, 1);
            let b = graveyard_card(&mut state, 2);
            let group_id = replacement_origin_group(&mut state, &[a, b], position);
            let mut owner = take_owner(&mut state, group_id);
            begin_staged_arrangement(&state, &mut owner);
            owner.validate_staged().expect("the derived group is valid");
            let staged = owner.staged.as_mut().unwrap();
            staged.arrangements.push(staged.arrangements[0].clone());
            assert!(
                owner.validate_staged().is_err(),
                "duplicate keys are ambiguous"
            );
        }
    }

    /// CR 401.4: the persisted groups must jointly cover the approved
    /// positioned cohort with one group per owner/position key. Each group on
    /// its own is valid here; a repeated key and an approval whose whole group
    /// is missing are refused by the joint checks in
    /// `PendingBatchDeliveries::validate_staged`.
    #[test]
    fn staged_validator_requires_jointly_covering_groups_without_repeated_keys() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let b = graveyard_card(&mut state, 2);
        let members = [(a, LibraryPosition::Top), (b, LibraryPosition::Bottom)]
            .into_iter()
            .map(|(id, position)| {
                staged_member(
                    &state,
                    id,
                    Some(approved_library_event(&state, id, position)),
                    StagedBatchMemberState::Approved,
                    Zone::Graveyard,
                    None,
                )
            })
            .collect();
        let group_id = push_approved_staged(&mut state, members, BatchDeliveryStage::Approving);
        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        owner.staged.as_mut().unwrap().stage = BatchDeliveryStage::Delivering;
        owner
            .validate_staged()
            .expect("control: the Top and Bottom groups jointly cover both approvals");

        let mut repeated = owner.clone();
        let staged = repeated.staged.as_mut().unwrap();
        staged.arrangements.push(staged.arrangements[0].clone());
        assert_eq!(
            repeated.validate_staged().unwrap_err(),
            "staged arrangements repeat an owner/position group"
        );

        let mut missing = owner.clone();
        missing
            .staged
            .as_mut()
            .unwrap()
            .arrangements
            .retain(|arrangement| arrangement.position != LibraryPosition::Bottom);
        assert_eq!(
            missing.validate_staged().unwrap_err(),
            "a positioned staged approval has no arrangement group",
            "the Bottom approval is covered by no group"
        );
    }

    #[test]
    fn staged_validator_rejects_duplicate_submitted_seed_keys_with_disjoint_members() {
        for position in [
            LibraryPosition::Top,
            LibraryPosition::Bottom,
            LibraryPosition::NthFromTop { n: 2 },
        ] {
            let mut state = member_stage_fixture(BatchDeliveryStage::Approving);
            let owner = state.active_batch_delivery_mut().unwrap();
            let staged = owner.staged.as_mut().unwrap();
            staged.arrangements.push(StagedLibraryArrangement {
                position,
                batch: MassLibraryOrderBatch {
                    owner: PlayerId(0),
                    arranger: None,
                    members: vec![MassLibraryOrderMember::card(
                        staged.members[0].identity,
                        Zone::Graveyard,
                    )],
                },
                status: StagedArrangementStatus::Submitted,
            });
            owner
                .validate_staged()
                .expect("control: one submitted seed at the key is valid");
            let staged = owner.staged.as_mut().unwrap();
            let mut duplicate = staged.arrangements[0].clone();
            duplicate.batch.members = vec![MassLibraryOrderMember::card(
                staged.members[1].identity,
                Zone::Graveyard,
            )];
            staged.arrangements.push(duplicate);
            assert_eq!(
                owner.validate_staged().unwrap_err(),
                "staged arrangements repeat an owner/position group",
                "disjoint Submitted seeds must not bypass key uniqueness"
            );
        }
    }

    #[test]
    fn staged_validator_requires_group_for_every_positioned_approval() {
        for stage in [
            BatchDeliveryStage::Arranging,
            BatchDeliveryStage::Delivering,
        ] {
            let mut state = GameState::new_two_player(42);
            effect_source(&mut state);
            let a = graveyard_card(&mut state, 1);
            let b = graveyard_card(&mut state, 2);
            let members = [(a, LibraryPosition::Top), (b, LibraryPosition::Bottom)]
                .into_iter()
                .map(|(id, position)| {
                    staged_member(
                        &state,
                        id,
                        Some(approved_library_event(&state, id, position)),
                        StagedBatchMemberState::Approved,
                        Zone::Graveyard,
                        None,
                    )
                })
                .collect();
            let group_id = push_approved_staged(&mut state, members, BatchDeliveryStage::Approving);
            let mut owner = take_owner(&mut state, group_id);
            begin_staged_arrangement(&state, &mut owner);
            owner.staged.as_mut().unwrap().stage = stage;
            owner
                .validate_staged()
                .expect("Top and Bottom are independent valid keys");
            let missing = owner.staged.as_mut().unwrap().arrangements.remove(0);
            assert!(owner.validate_staged().is_err(), "every key needs a group");
            owner
                .staged
                .as_mut()
                .unwrap()
                .arrangements
                .insert(0, missing);
            owner.staged.as_mut().unwrap().arrangements[0]
                .batch
                .members
                .clear();
            assert!(
                owner.validate_staged().is_err(),
                "a group must cover its approval"
            );
            owner.staged.as_mut().unwrap().arrangements.clear();
            assert!(
                owner.validate_staged().is_err(),
                "an empty set omits every key"
            );
        }
    }

    #[test]
    fn staged_validator_rejects_identity_at_another_approved_key() {
        for stage in [
            BatchDeliveryStage::Arranging,
            BatchDeliveryStage::Delivering,
        ] {
            for both_top in [false, true] {
                let mut state = GameState::new_two_player(42);
                effect_source(&mut state);
                let a = graveyard_card(&mut state, 1);
                let b = graveyard_card(&mut state, 2);
                let members = [
                    (a, LibraryPosition::Top),
                    (
                        b,
                        if both_top {
                            LibraryPosition::Top
                        } else {
                            LibraryPosition::Bottom
                        },
                    ),
                ]
                .into_iter()
                .map(|(id, position)| {
                    staged_member(
                        &state,
                        id,
                        Some(approved_library_event(&state, id, position)),
                        StagedBatchMemberState::Approved,
                        Zone::Graveyard,
                        None,
                    )
                })
                .collect();
                let group =
                    push_approved_staged(&mut state, members, BatchDeliveryStage::Approving);
                let mut owner = take_owner(&mut state, group);
                begin_staged_arrangement(&state, &mut owner);
                let staged = owner.staged.as_mut().unwrap();
                staged.stage = stage;
                staged.cursor = 0;
                for arrangement in &mut staged.arrangements {
                    arrangement.status = StagedArrangementStatus::Submitted;
                }
                owner.validate_staged().expect("valid approved keys");
                let staged = owner.staged.as_mut().unwrap();
                if both_top {
                    let mut wrong = staged.arrangements[0].clone();
                    wrong.position = LibraryPosition::Bottom;
                    wrong
                        .batch
                        .members
                        .retain(|entry| entry.identity.object_id == a);
                    staged.arrangements.insert(0, wrong);
                } else {
                    let wrong = staged.arrangements[1].batch.members[0].clone();
                    staged.arrangements[0].batch.members.push(wrong);
                }
                assert!(
                    owner.validate_staged().is_err(),
                    "{stage:?}, both_top={both_top}"
                );
            }
        }
    }

    #[test]
    fn staged_validator_rejects_arrangement_outside_numbered_group_domain() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let a = library_card(&mut state, 1);
        let group =
            replacement_origin_group(&mut state, &[a], LibraryPosition::NthFromTop { n: 2 });
        let mut owner = take_owner(&mut state, group);
        let staged = owner.staged.as_mut().unwrap();
        staged.stage = BatchDeliveryStage::Delivering;
        staged.cursor = 0;
        owner
            .validate_staged()
            .expect("ungrouped library-origin numbered placement is valid");
        let staged = owner.staged.as_mut().unwrap();
        staged.arrangements.push(StagedLibraryArrangement {
            position: LibraryPosition::NthFromTop { n: 2 },
            batch: MassLibraryOrderBatch {
                owner: PlayerId(0),
                arranger: None,
                members: vec![MassLibraryOrderMember::card(
                    staged.members[0].identity,
                    Zone::Library,
                )],
            },
            status: StagedArrangementStatus::Submitted,
        });
        assert_eq!(
            owner
                .validate_staged()
                .expect_err("library-origin numbered placement is ungrouped"),
            "a staged arrangement is outside the approved grouping domain"
        );
    }

    #[test]
    fn staged_arrangement_slot_uses_the_approved_key() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let sentinel = library_card(&mut state, 10);
        let a = graveyard_card(&mut state, 1);
        let b = graveyard_card(&mut state, 2);
        let members = [(a, LibraryPosition::Top), (b, LibraryPosition::Bottom)]
            .into_iter()
            .map(|(id, position)| {
                staged_member(
                    &state,
                    id,
                    Some(approved_library_event(&state, id, position)),
                    StagedBatchMemberState::Approved,
                    Zone::Graveyard,
                    None,
                )
            })
            .collect();
        let group = push_approved_staged(&mut state, members, BatchDeliveryStage::Approving);
        let mut owner = take_owner(&mut state, group);
        begin_staged_arrangement(&state, &mut owner);
        let staged = owner.staged.as_mut().unwrap();
        // A malformed duplicate must not redirect B from its approved Bottom.
        let b_entry = staged.arrangements[1].batch.members[0].clone();
        staged.arrangements[0].batch.members.push(b_entry);
        for member in &owner.staged.as_ref().unwrap().members {
            let slot = staged_arrangement_slot(&state, &owner, member).unwrap();
            zones::move_to_library_at_index(
                &mut state,
                member.identity.object_id,
                Some(slot),
                &mut Vec::new(),
            );
        }
        assert_eq!(
            state
                .library_of(PlayerId(0))
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            [a, sentinel, b]
        );
    }

    fn parked_population_for_decode(destroy: bool) -> GameState {
        let mut state = GameState::new_two_player(42);
        let source = effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let mut member = staged_member(
            &state,
            a,
            None,
            StagedBatchMemberState::Unconsulted,
            Zone::Graveyard,
            None,
        );
        if destroy {
            member.operation = StagedMemberOperation::Destroy(StagedDestroyOperation {
                source: Some(source),
                cant_regenerate: false,
                outer: StagedDestroyOuterApproval::Unapproved,
            });
        } else {
            // CR 608.2c: the ChangeZone population's writer records the
            // instruction's performer on every member request.
            member.request.performed_by = Some(PlayerId(0));
        }
        let group = push_approved_staged(&mut state, vec![member], BatchDeliveryStage::Approving);
        let completion = if destroy {
            BatchCompletion::DestroyPopulationSettled {
                ability: Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    vec![],
                    source,
                    PlayerId(0),
                )),
                pending_return_result_producer: None,
                settled_destroyed: None,
            }
        } else {
            BatchCompletion::ChangeZonePopulationSettled {
                tail: Box::new(ChangeZoneBatchTail {
                    group_id: group,
                    effect_kind: EffectKind::ChangeZone,
                    source_id: source,
                    controller: PlayerId(0),
                    destination: Zone::Graveyard,
                    count: ChangeZoneCountPolicy::MassAllMembers,
                    pending_return_result_producer: None,
                    own_exile_links: crate::types::game_state::OwnExileLinkSettlement::Retain,
                    entry_collector: Default::default(),
                    arrangement: ChangeZoneArrangementPlan::OrdinaryDelivery,
                }),
                settled: None,
            }
        };
        state.active_batch_delivery_mut().unwrap().completion = Some(completion);
        state
    }

    #[test]
    fn staged_population_decode_rejects_premature_settlement() {
        for destroy in [true, false] {
            let state = parked_population_for_decode(destroy);
            let mut wire = serde_json::to_value(&state).unwrap();
            serde_json::from_value::<GameState>(wire.clone()).expect("valid parked population");
            // Mutate the valid wire, not the live owner: malformed saves must fail decoding.
            fn settle_population(value: &mut serde_json::Value) {
                match value {
                    serde_json::Value::Object(fields) => {
                        if let Some(payload) = fields.get_mut("ChangeZonePopulationSettled") {
                            payload["settled"] = serde_json::json!({
                                "policy_count": 0, "arrival_count": 0
                            });
                        }
                        if let Some(payload) = fields.get_mut("DestroyPopulationSettled") {
                            payload["settled_destroyed"] = serde_json::json!([]);
                        }
                        for child in fields.values_mut() {
                            settle_population(child);
                        }
                    }
                    serde_json::Value::Array(values) => {
                        for child in values {
                            settle_population(child);
                        }
                    }
                    _ => {}
                }
            }
            settle_population(&mut wire);
            assert!(
                serde_json::from_value::<GameState>(wire).is_err(),
                "destroy={destroy}"
            );
        }
    }

    #[test]
    fn staged_population_decode_rejects_published_return_result() {
        let mut state = parked_population_for_decode(false);
        let occurrence = ReturnResultOccurrenceId(1);
        let result = ReturnResultId(1);
        state.next_return_result_occurrence_id = 2;
        state.active_return_result_occurrence = Some(occurrence);
        state
            .return_result_frames
            .insert(occurrence, Default::default());
        let Some(BatchCompletion::ChangeZonePopulationSettled { tail, .. }) =
            &mut state.active_batch_delivery_mut().unwrap().completion
        else {
            unreachable!()
        };
        tail.pending_return_result_producer = Some((occurrence, result));
        let valid = serde_json::to_value(&state).unwrap();
        serde_json::from_value::<GameState>(valid).expect("valid unpublished population result");
        state
            .return_result_frames
            .get_mut(&occurrence)
            .unwrap()
            .insert(
                result,
                crate::types::game_state::InstructionResult::ZoneChanges(vec![]),
            );
        let malformed = serde_json::to_value(&state).unwrap();
        assert!(serde_json::from_value::<GameState>(malformed).is_err());
    }

    #[test]
    fn staged_validator_only_accepts_submitted_arrangements_during_approval() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let group_id = replacement_origin_group(&mut state, &[a], LibraryPosition::Top);
        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        let staged = owner.staged.as_mut().unwrap();
        staged.stage = BatchDeliveryStage::Approving;
        for member in &mut staged.members {
            member.state = StagedBatchMemberState::Unconsulted;
            member.approved_event = None;
        }
        sync_staged_requests(&mut owner);
        assert!(
            owner.validate_staged().is_err(),
            "approval cannot retain an unsubmitted arrangement"
        );
        owner.staged.as_mut().unwrap().arrangements[0].status = StagedArrangementStatus::Submitted;
        owner
            .validate_staged()
            .expect("a submitted seed can precede consultation of the remaining members");
    }

    #[test]
    fn staged_arrangement_prompt_and_payload_are_redacted_for_every_viewer() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let b = graveyard_card(&mut state, 2);
        let group_id = replacement_origin_group(&mut state, &[a, b], LibraryPosition::Bottom);
        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        assert!(publish_next_staged_arrangement(&mut state, &mut owner).is_some());
        put_owner(&mut state, owner);
        let (offered, _) = arrangement_prompt(&state);

        // 0/1 are the players (actor/opponent); 7 is a spectator with no seat.
        for viewer in [PlayerId(0), PlayerId(1), PlayerId(7)] {
            let projected = crate::game::visibility::filter_state_for_viewer(&state, viewer);
            assert!(
                projected.active_batch_delivery().is_none(),
                "no staged owner is projected to viewer {viewer:?}"
            );
            let WaitingFor::DigRestSplitChoice {
                cards, completion, ..
            } = &projected.waiting_for
            else {
                panic!("the prompt survives as a prompt");
            };
            assert_eq!(
                cards.len(),
                offered.len(),
                "the offered card count is visible to every viewer"
            );
            assert!(
                completion.is_none(),
                "the batch continuation (and its group id) is stripped for {viewer:?}"
            );
            let wire = serde_json::to_string(&projected).expect("projection serializes");
            assert!(
                !wire.contains("\"staged\""),
                "the staged payload never reaches a client projection"
            );
        }
        let spectator = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(7));
        let wire = serde_json::to_string(&spectator).unwrap();
        assert!(!wire.contains("logical_group_id"));
    }

    #[test]
    fn mixed_destination_batch_stays_on_the_legacy_path() {
        let mut state = GameState::new_two_player(42);
        let source = effect_source(&mut state);
        let milled = library_card(&mut state, 10);
        let creature = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Stays put".to_string(),
            Zone::Battlefield,
        );
        let mixed = vec![
            ZoneMoveRequest::effect(milled, Zone::Graveyard, source),
            ZoneMoveRequest::effect(creature, Zone::Battlefield, source),
        ];
        assert!(
            !staged_batch_admission(&state, &mixed),
            "a battlefield-destination member keeps the batch on the legacy path"
        );
        assert!(staged_batch_admission(
            &state,
            &[ZoneMoveRequest::effect(milled, Zone::Graveyard, source)]
        ));
        let mut events = Vec::new();
        let result = move_objects_simultaneously(&mut state, mixed, &mut events);
        assert!(matches!(result, SimultaneousMoveResult::Done));
        assert!(state.active_batch_delivery().is_none());
        assert_eq!(state.objects[&milled].zone, Zone::Graveyard);
        assert_eq!(
            state.objects[&creature].zone,
            Zone::Battlefield,
            "the refused member remains on the legacy path too"
        );
    }

    fn library_order_member(
        identity: ObjectIncarnationRef,
        origin: Zone,
    ) -> MassLibraryOrderMember {
        MassLibraryOrderMember::card(identity, origin)
    }

    #[test]
    fn arrangement_rank_offsets_ignore_members_never_inserted() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let sentinel = library_card(&mut state, 10);
        let b = library_card(&mut state, 11);
        let c = library_card(&mut state, 12);
        // A is a token outside the battlefield: `move_to_library_at_index`
        // refuses it, so it is Remained and never inserted.
        let a = create_object(
            &mut state,
            CardId(13),
            PlayerId(0),
            "Refused token".to_string(),
            Zone::Exile,
        );
        state.objects.get_mut(&a).unwrap().is_token = true;

        let approved = |id: ObjectId| {
            let mut event = approved_library_event(&state, id, LibraryPosition::Bottom);
            if let ProposedEvent::ZoneChange {
                from,
                library_placement,
                ..
            } = &mut event
            {
                *from = state.objects[&id].zone;
                *library_placement = Some(Box::new(LibraryPosition::Bottom));
            }
            event
        };
        let members = vec![
            staged_member(
                &state,
                a,
                Some(approved(a)),
                StagedBatchMemberState::Approved,
                Zone::Exile,
                None,
            ),
            staged_member(
                &state,
                b,
                Some(approved(b)),
                StagedBatchMemberState::Approved,
                Zone::Library,
                None,
            ),
            staged_member(
                &state,
                c,
                Some(approved(c)),
                StagedBatchMemberState::Approved,
                Zone::Library,
                None,
            ),
        ];
        let group_id = push_approved_staged(&mut state, members, BatchDeliveryStage::Approving);
        let mut owner = take_owner(&mut state, group_id);
        {
            let staged = owner.staged.as_mut().unwrap();
            staged.stage = BatchDeliveryStage::Delivering;
            staged.cursor = 0;
            staged.arrangements = vec![StagedLibraryArrangement {
                position: LibraryPosition::Bottom,
                batch: MassLibraryOrderBatch {
                    owner: PlayerId(0),
                    arranger: None,
                    members: staged
                        .members
                        .iter()
                        .map(|member| library_order_member(member.identity, Zone::Library))
                        .collect(),
                },
                status: StagedArrangementStatus::Derived,
            }];
        }
        let mut events = Vec::new();
        assert_eq!(
            deliver_staged_members(&mut state, &mut owner, &mut events),
            StagedStop::Delivered
        );
        let staged = owner.staged.as_ref().unwrap();
        assert_eq!(
            staged.members[0].terminal,
            Some(ZoneMoveCompletion::Remained),
            "a refused token is Remained and not inserted"
        );
        assert_eq!(state.objects[&a].zone, Zone::Exile);
        let library: Vec<ObjectId> = state.players[0].library.iter().copied().collect();
        assert_eq!(
            library,
            [sentinel, b, c],
            "the later insertions keep their submitted order at the tail"
        );
    }

    #[test]
    fn staged_approval_owner_requires_the_exact_parked_boundary() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let identity = ObjectIncarnationRef::from_object(&state.objects[&a]);
        let prepared = ProposedEvent::zone_change(a, Zone::Graveyard, Zone::Library, None);
        let mut changed = prepared.clone();
        if let ProposedEvent::ZoneChange { to, .. } = &mut changed {
            *to = Zone::Exile;
        }
        let member = staged_member(
            &state,
            a,
            Some(prepared.clone()),
            StagedBatchMemberState::Unconsulted,
            Zone::Graveyard,
            None,
        );
        let group_id =
            push_approved_staged(&mut state, vec![member], BatchDeliveryStage::Approving);
        let parked = PendingZoneChangeDelivery::new(identity, changed);
        let mut owner = take_owner(&mut state, group_id);
        // CR 616.1 + CR 101.4: the parked boundary belongs to the asking
        // member (by identity), which is mid-consultation as a parked zone
        // move leaves it.
        set_fixture_member_state(
            &mut owner.staged.as_mut().unwrap().members[0],
            StagedBatchMemberState::InnerConsulting,
        );
        sync_staged_requests(&mut owner);
        make_asking(&mut owner, 0);
        owner.paused_current = Some(parked.clone());
        put_owner(&mut state, owner);
        assert!(staged_approval_owner(&state, &parked).is_some());
        let mut owner = take_owner(&mut state, group_id);
        owner.paused_current = Some(PendingZoneChangeDelivery::new(identity, prepared));
        put_owner(&mut state, owner);
        assert!(
            staged_approval_owner(&state, &parked).is_none(),
            "a different parked proposal cannot be consumed as this member's approval"
        );
    }
    #[test]
    fn approving_drain_retains_a_live_child_then_finalizes() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let mut member = staged_member(
            &state,
            a,
            None,
            StagedBatchMemberState::PreventedWithChild,
            Zone::Graveyard,
            None,
        );
        member.pending_outcome = Some(StagedMemberOutcome::Prevented);
        let group_id =
            push_approved_staged(&mut state, vec![member], BatchDeliveryStage::Approving);
        let mut owner = take_owner(&mut state, group_id);
        owner.staged.as_mut().unwrap().cursor = 0;
        put_owner(&mut state, owner);
        state.waiting_for = WaitingFor::GameOver {
            winner: Some(PlayerId(0)),
        };
        let mut events = Vec::new();
        drain_pending_batch_deliveries(&mut state, &mut events);
        let owner = state
            .active_batch_delivery()
            .expect("the batch stays parked");
        let staged = owner.staged.as_ref().unwrap();
        assert_eq!(
            staged.members[0].state,
            StagedBatchMemberState::PreventedWithChild,
            "a live child is not finalized early"
        );
        assert!(staged.members[0].pending_outcome.is_some());

        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        drain_pending_batch_deliveries(&mut state, &mut events);
        assert!(
            state.active_batch_delivery().is_none(),
            "the settled child lets the batch finish"
        );
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    #[test]
    fn staged_repark_preserves_carried_completion_and_deferred_events() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let b = graveyard_card(&mut state, 2);
        let group_id = replacement_origin_group(&mut state, &[a, b], LibraryPosition::Bottom);
        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        assert!(publish_next_staged_arrangement(&mut state, &mut owner).is_some());
        owner.completion = Some(BatchCompletion::ReturnAsAuraNoTargetComplete { source_id: a });
        owner.attempted = vec![a, b];
        owner.zone_change_record_start = 7;
        owner.deferred_events = vec![GameEvent::ManaAdded {
            player_id: PlayerId(0),
            mana_type: crate::types::mana::ManaType::Colorless,
            source_id: a,
            tap_state: crate::types::events::ManaTapState::from_tap(false),
        }];
        put_owner(&mut state, owner);
        let mut events = Vec::new();
        drain_pending_batch_deliveries(&mut state, &mut events);
        let owner = state.active_batch_delivery().expect("arranging re-parks");
        assert_eq!(
            owner.completion,
            Some(BatchCompletion::ReturnAsAuraNoTargetComplete { source_id: a })
        );
        assert_eq!(owner.attempted, vec![a, b]);
        assert_eq!(owner.zone_change_record_start, 7);
        assert_eq!(owner.deferred_events.len(), 1);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::DigRestSplitChoice { .. }
        ));
    }

    /// CR 608.2c + CR 608.2d: settlement may itself expose the completion's
    /// ordering choice; only that answer may resume the shared epilogue.
    #[test]
    fn staged_settle_with_live_completion_prompt_returns_parked() {
        // Infrastructure exception: Abundance is the printed analogue for the
        // RevealRestPile completion. Its kept Library→Hand move is never
        // admitted by production staging; this synthetic owner isolates the
        // live completion prompt's handback.
        let mut state = GameState::new_two_player(0x326);
        let source = effect_source(&mut state);
        let kept = library_card(&mut state, 1);
        let misses = vec![library_card(&mut state, 2), library_card(&mut state, 3)];
        let member = staged_member(
            &state,
            kept,
            None,
            StagedBatchMemberState::InnerConsulting,
            Zone::Hand,
            None,
        );
        let group_id =
            push_approved_staged(&mut state, vec![member], BatchDeliveryStage::Approving);
        let mut owner = take_owner(&mut state, group_id);
        // CR 616.1: the result is recorded for the asking member (by identity).
        make_asking(&mut owner, 0);
        owner.completion = Some(BatchCompletion::RevealRestPile {
            delivery_stage: DigDeliveryStage::Rest,
            player: PlayerId(0),
            source_id: Some(source),
            rest_cards: misses.clone(),
            rest_destination: Zone::Library,
            rest_remainder: crate::types::ability::DigRestRemainder::Route,
            rest_order: DigRestOrder::PlayerChoice,
            rest_split_top_count: None,
            clear_markers: misses.clone(),
            publish_tracked_set: None,
            publish_tracked_set_cause: None,
            emit_reveal_until_resolved: None,
            reveal_until_hit_snapshot: None,
            manifested_for_continuation: None,
            kept_delivery: Default::default(),
            continuation_targets: Vec::new(),
            rest_delivery: Default::default(),
            second_keep: None,
        });
        put_owner(&mut state, owner);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let handback = record_staged_batch_consultation_result(
            &mut state,
            group_id,
            StagedMemberOutcome::Approved(ProposedEvent::zone_change(
                kept,
                Zone::Library,
                Zone::Hand,
                Some(source),
            )),
            &mut Vec::new(),
            0,
        );
        let StagedConsultationHandback::Parked(waiting) = handback else {
            panic!("settlement must preserve the live completion prompt");
        };
        let WaitingFor::RevealUntilBottomOrder { player, cards, .. } = &*waiting else {
            panic!("expected remainder ordering, got {waiting:?}");
        };
        assert_eq!(*player, PlayerId(0));
        assert_eq!(cards, &misses);
        assert_eq!(state.waiting_for, *waiting);
        assert_eq!(state.objects[&kept].zone, Zone::Hand);
        assert!(misses
            .iter()
            .all(|id| state.objects[id].zone == Zone::Library));
        assert!(state.active_batch_delivery().is_none());
    }

    #[test]
    fn staged_completion_runs_exactly_once() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        library_card(&mut state, 10);
        let a = graveyard_card(&mut state, 1);
        let members = vec![staged_member(
            &state,
            a,
            Some(approved_library_event(&state, a, LibraryPosition::Bottom)),
            StagedBatchMemberState::Approved,
            Zone::Graveyard,
            None,
        )];
        let _group_id = push_approved_staged(&mut state, members, BatchDeliveryStage::Delivering);
        {
            let owner = state
                .resolution_stack
                .active_batch_delivery_mut()
                .expect("staged owner");
            owner.staged.as_mut().unwrap().cursor = 0;
            owner.completion = Some(BatchCompletion::ReturnAsAuraNoTargetComplete { source_id: a });
        }
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let mut events = Vec::new();
        drain_pending_batch_deliveries(&mut state, &mut events);
        assert!(state.active_batch_delivery().is_none(), "settled once");
        let completions = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::EffectResolved { source_id, .. } if *source_id == a
                )
            })
            .count();
        assert_eq!(completions, 1, "the completion runs exactly once");
        drain_pending_batch_deliveries(&mut state, &mut events);
        assert_eq!(
            events
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        GameEvent::EffectResolved { source_id, .. } if *source_id == a
                    )
                })
                .count(),
            1,
            "a second drain cannot re-run a settled completion"
        );
        assert!(state.active_batch_delivery().is_none());
    }

    #[test]
    fn staged_approving_pause_round_trips() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let prepared = ProposedEvent::zone_change(a, Zone::Graveyard, Zone::Library, None);
        let member = staged_member(
            &state,
            a,
            None,
            StagedBatchMemberState::InnerConsulting,
            Zone::Graveyard,
            None,
        );
        let group_id =
            push_approved_staged(&mut state, vec![member], BatchDeliveryStage::Approving);
        let mut owner = take_owner(&mut state, group_id);
        let identity = owner.staged.as_ref().unwrap().members[0].identity;
        // CR 616.1 + CR 101.4: the pause belongs to the asking member, which
        // the sweep cursor has passed (it was the cursor member before the
        // scheduler); both round-trip.
        make_asking(&mut owner, 0);
        owner.paused_current = Some(PendingZoneChangeDelivery::new(identity, prepared));
        put_owner(&mut state, owner);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let before = state.active_batch_delivery().unwrap().staged.clone();
        assert_eq!(
            before.as_ref().and_then(|staged| staged.asking),
            Some(identity),
            "premise: the paused member is the asking one"
        );
        let wire = serde_json::to_value(&state).expect("paused staged state serializes");
        let restored: GameState =
            serde_json::from_value(wire).expect("paused staged state decodes");
        assert_eq!(
            restored.active_batch_delivery().unwrap().staged,
            before,
            "an Approving pause round-trips its cursor members and boundary"
        );
    }

    fn run_permutation(permutation: [bool; 2]) -> (GameState, GameState, Vec<GameEvent>) {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        library_card(&mut state, 10);
        let a = graveyard_card(&mut state, 1);
        let b = graveyard_card(&mut state, 2);
        let group_id = replacement_origin_group(&mut state, &[a, b], LibraryPosition::Top);
        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        assert!(publish_next_staged_arrangement(&mut state, &mut owner).is_some());
        put_owner(&mut state, owner);
        let (offered, top_count) = arrangement_prompt(&state);
        let submitted = if permutation[0] {
            vec![offered[1], offered[0]]
        } else {
            offered.clone()
        };
        let before = state.clone();
        let mut events = Vec::new();
        submit_staged_batch_arrangement(
            &mut state,
            group_id,
            PlayerId(0),
            &offered,
            top_count,
            DigRestSplitScope::OrderOnly,
            &submitted,
            &mut events,
        )
        .unwrap();
        (before, state, events)
    }

    #[test]
    fn staged_delivery_public_events_are_permutation_independent() {
        let first = run_permutation([false, false]);
        let second = run_permutation([true, false]);
        assert_eq!(
            first.2, second.2,
            "the public occurrence order cannot reveal the private rank order"
        );
        for viewer in [PlayerId(0), PlayerId(1)] {
            assert_eq!(
                crate::game::visibility::filter_events_for_viewer(&first.2, &first.1, viewer),
                crate::game::visibility::filter_events_for_viewer(&second.2, &second.1, viewer),
                "viewer {viewer:?} receives identical filtered events for both permutations"
            );
            assert_eq!(
                crate::game::log::resolve_log_entries(&first.2, &first.0, &first.1),
                crate::game::log::resolve_log_entries(&second.2, &second.0, &second.1),
                "the public log is identical for both permutations"
            );
        }
    }

    #[test]
    fn delivery_stage_pause_retains_the_member_slice_and_terminal() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let creature = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Delivered then paused".to_string(),
            Zone::Battlefield,
        );
        let event = ProposedEvent::zone_change(creature, Zone::Battlefield, Zone::Graveyard, None);
        let member = staged_member(
            &state,
            creature,
            Some(event.clone()),
            StagedBatchMemberState::Approved,
            Zone::Graveyard,
            None,
        );
        // A second member keeps the batch parked after the reconciliation so
        // the retained occurrence can be inspected.
        let trailing = graveyard_card(&mut state, 21);
        let mut trailing_member = staged_member(
            &state,
            trailing,
            Some(ProposedEvent::zone_change(
                trailing,
                Zone::Graveyard,
                Zone::Graveyard,
                None,
            )),
            StagedBatchMemberState::Unconsulted,
            Zone::Graveyard,
            None,
        );
        trailing_member.announcement_index = 1;
        let group_id = push_approved_staged(
            &mut state,
            vec![member.clone(), trailing_member],
            BatchDeliveryStage::Delivering,
        );
        // The real delivery slice: a direct zone move whose record carries the
        // member's exact incarnation.
        let mut delivered = Vec::new();
        crate::game::zones::move_to_zone(&mut state, creature, Zone::Graveyard, &mut delivered);
        let paused = staged_delivery_pause(&state, group_id, &member, &event, &delivered);
        assert_eq!(
            paused.terminal_completion_after_resume(),
            ZoneMoveCompletion::Moved,
            "the retained slice classifies the pause"
        );
        let mut owner = take_owner(&mut state, group_id);
        owner.staged.as_mut().unwrap().cursor = 0;
        owner.paused_current = Some(paused);
        put_owner(&mut state, owner);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let mut events = Vec::new();
        drain_pending_batch_deliveries(&mut state, &mut events);
        let owner = state
            .active_batch_delivery()
            .expect("the trailing unconsulted member reprieves the batch");
        let staged = owner.staged.as_ref().unwrap();
        assert_eq!(
            staged.members[0].terminal,
            Some(ZoneMoveCompletion::Moved),
            "the resumed member is Moved, not misclassified Remained"
        );
        assert_eq!(staged.cursor, 1);
        assert!(
            owner
                .logical_zone_change_group
                .all_origin_occurrences
                .iter()
                .any(|occurrence| matches!(
                    occurrence.event,
                    GameEvent::ZoneChanged { object_id, .. } if object_id == creature
                )),
            "the paused member's occurrence enters the batch's retained list"
        );
    }

    /// CR 603.10a + CR 702.89a. Synthetic (unit level), with Akroma's
    /// Vengeance over a Hyena Umbra host as the nearest printed analogue: one
    /// `run_staged_batch` call whose approval already put a member into the
    /// graveyard (the Aura its armor destroyed) and which then stops in the
    /// delivery stage on a member that is not yet approved. The stop parks the
    /// run's approval segment: the departure is collected into the batch's own
    /// group exactly once and the run's events are held on the owner. No
    /// printed population is known to combine an approval-time departure with
    /// a delivery-stage stop in one run, so this drives the branch directly.
    #[test]
    fn delivering_stop_parks_the_runs_approval_segment() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let aura = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Departed during approval".to_string(),
            Zone::Battlefield,
        );
        let aura_member = staged_member(
            &state,
            aura,
            None,
            StagedBatchMemberState::Abandoned,
            Zone::Graveyard,
            None,
        );
        let waiting = graveyard_card(&mut state, 21);
        let waiting_member = staged_member(
            &state,
            waiting,
            None,
            StagedBatchMemberState::Unconsulted,
            Zone::Graveyard,
            None,
        );
        let group_id = push_approved_staged(
            &mut state,
            vec![aura_member, waiting_member],
            BatchDeliveryStage::Delivering,
        );
        let mut owner = take_owner(&mut state, group_id);
        owner.staged.as_mut().unwrap().cursor = 0;
        let is_aura_move = |event: &GameEvent| matches!(event, GameEvent::ZoneChanged { object_id, .. } if *object_id == aura);
        // The run's approval segment: the Aura's own departure.
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, aura, Zone::Graveyard, &mut events);
        assert_eq!(events.iter().filter(|event| is_aura_move(event)).count(), 1);

        let stop = run_staged_batch(&mut state, &mut owner, &mut events, 0);

        assert_eq!(
            stop,
            StagedStop::Paused,
            "the unapproved member stops delivery"
        );
        assert!(events.is_empty(), "the run's events are held on the owner");
        assert_eq!(
            owner
                .deferred_events
                .iter()
                .filter(|event| is_aura_move(event))
                .count(),
            1
        );
        assert_eq!(
            owner
                .logical_zone_change_group
                .all_origin_occurrences
                .iter()
                .filter(|occurrence| is_aura_move(&occurrence.event))
                .count(),
            1,
            "the approval-time departure is collected into the batch's group once"
        );
    }

    #[test]
    fn staged_discard_choice_child_reaches_the_drain_through_resume_frames() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let mut member = staged_member(
            &state,
            a,
            None,
            StagedBatchMemberState::PreventedWithChild,
            Zone::Graveyard,
            None,
        );
        member.pending_outcome = Some(StagedMemberOutcome::Prevented);
        let group_id =
            push_approved_staged(&mut state, vec![member], BatchDeliveryStage::Approving);
        let mut owner = take_owner(&mut state, group_id);
        // CR 616.1: the prevented member with the live child is the asking
        // member (by identity).
        make_asking(&mut owner, 0);
        put_owner(&mut state, owner);
        state.waiting_for = WaitingFor::DiscardChoice {
            player: PlayerId(0),
            count: 1,
            cards: vec![a],
            source_id: a,
            effect_kind: EffectKind::Discard,
            up_to: false,
            unless_filter: None,
            discard_frame: None,
            occurrence_owner: Some(
                crate::types::game_state::DiscardOccurrenceOwner::EnclosingAction,
            ),
        };
        let mut events = Vec::new();
        crate::game::effects::resume_resolution_frames(&mut state, &mut events);
        let staged = state
            .active_batch_delivery()
            .expect("a live child keeps the batch parked")
            .staged
            .as_ref()
            .unwrap();
        assert_eq!(
            staged.members[0].state,
            StagedBatchMemberState::PreventedWithChild,
            "a live DiscardChoice child is not finalized"
        );
        assert!(staged.members[0].pending_outcome.is_some());

        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        crate::game::effects::resume_resolution_frames(&mut state, &mut events);
        assert!(
            state.active_batch_delivery().is_none(),
            "the answered child reaches the drain through resume_resolution_frames"
        );
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    #[test]
    fn staged_approval_defers_a_nested_replacement_result() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let identity = ObjectIncarnationRef::from_object(&state.objects[&a]);
        let event = ProposedEvent::zone_change(a, Zone::Graveyard, Zone::Library, None);
        let member = staged_member(
            &state,
            a,
            None,
            StagedBatchMemberState::InnerConsulting,
            Zone::Graveyard,
            None,
        );
        let group_id =
            push_approved_staged(&mut state, vec![member], BatchDeliveryStage::Approving);
        let parked = PendingZoneChangeDelivery::new(identity, event.clone());
        let mut owner = take_owner(&mut state, group_id);
        // CR 616.1: the parked boundary belongs to the asking member (by
        // identity).
        make_asking(&mut owner, 0);
        owner.staged.as_mut().unwrap().members[0].pending_outcome =
            Some(StagedMemberOutcome::Prevented);
        owner.paused_current = Some(parked.clone());
        put_owner(&mut state, owner);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        assert_eq!(
            staged_approval_owner(&state, &parked).map(|(_, fresh)| fresh),
            Some(false),
            "a retained outcome defers the nested result"
        );
        let mut events = Vec::new();
        let _ = record_staged_batch_consultation_result(
            &mut state,
            group_id,
            StagedMemberOutcome::Approved(event),
            &mut events,
            0,
        );
        let staged = state
            .active_batch_delivery()
            .expect("the batch stays parked")
            .staged
            .as_ref()
            .unwrap();
        assert_eq!(
            staged.members[0].pending_outcome,
            Some(StagedMemberOutcome::Prevented),
            "the child's retained outcome is never overwritten"
        );
    }

    #[test]
    fn staged_arranging_pause_defers_occurrences_until_delivery() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        library_card(&mut state, 10);
        let a = graveyard_card(&mut state, 1);
        let b = graveyard_card(&mut state, 2);
        let group_id = replacement_origin_group(&mut state, &[a, b], LibraryPosition::Top);
        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        assert!(publish_next_staged_arrangement(&mut state, &mut owner).is_some());
        put_owner(&mut state, owner);
        let (offered, top_count) = arrangement_prompt(&state);

        assert!(
            state
                .active_batch_delivery()
                .unwrap()
                .logical_zone_change_group
                .all_origin_occurrences
                .is_empty(),
            "an Arranging pause appends no occurrence"
        );
        assert!(state.consumed_before_priority_trigger_events.is_empty());
        let mut events = Vec::new();
        drain_pending_batch_deliveries(&mut state, &mut events);
        assert!(
            state
                .active_batch_delivery()
                .unwrap()
                .logical_zone_change_group
                .all_origin_occurrences
                .is_empty(),
            "re-parking the Arranging prompt appends nothing"
        );

        submit_staged_batch_arrangement(
            &mut state,
            group_id,
            PlayerId(0),
            &offered,
            top_count,
            DigRestSplitScope::OrderOnly,
            &[offered[1], offered[0]],
            &mut events,
        )
        .expect("a full permutation is legal");
        assert!(state.active_batch_delivery().is_none());
        let delivered: Vec<ObjectId> = state
            .consumed_before_priority_trigger_events
            .iter()
            .filter_map(|occurrence| match &occurrence.event {
                GameEvent::ZoneChanged { object_id, .. } => Some(*object_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            delivered,
            [a, b],
            "after delivery the group's occurrences are announcement order"
        );
    }

    #[test]
    fn completion_and_battlefield_terminal_are_recorded_before_collection() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let creature = create_object(
            &mut state,
            CardId(30),
            PlayerId(0),
            "Prevented permanent".to_string(),
            Zone::Battlefield,
        );
        let mut member = staged_member(
            &state,
            creature,
            None,
            StagedBatchMemberState::Terminal,
            Zone::Graveyard,
            None,
        );
        member.terminal = Some(ZoneMoveCompletion::Prevented);
        let _group_id =
            push_approved_staged(&mut state, vec![member], BatchDeliveryStage::Delivering);
        {
            let owner = state
                .resolution_stack
                .active_batch_delivery_mut()
                .expect("staged owner");
            owner.completion = Some(BatchCompletion::ReturnAsAuraNoTargetComplete {
                source_id: creature,
            });
        }
        // The sweep alone records the Pending battlefield slot before the
        // complete collection runs; the settled segment holds no occurrence.
        let mut probe = state.active_batch_delivery().unwrap().clone();
        record_staged_terminals_for_settlement(&mut probe, &[]);
        assert_eq!(
            probe.logical_zone_change_group.terminal_outcomes[0],
            crate::types::game_state::LogicalZoneChangeTerminalOutcome::Prevented
        );

        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let mut events = Vec::new();
        drain_pending_batch_deliveries(&mut state, &mut events);
        assert!(state.active_batch_delivery().is_none());
        let completions = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::EffectResolved { source_id, .. } if *source_id == creature
                )
            })
            .count();
        assert_eq!(completions, 1, "the completion runs exactly once");
    }

    #[test]
    fn drain_paused_reconciliation_dedupes_a_prevented_terminal() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let creature = create_object(
            &mut state,
            CardId(31),
            PlayerId(0),
            "Prevented pause".to_string(),
            Zone::Battlefield,
        );
        let member = staged_member(
            &state,
            creature,
            None,
            StagedBatchMemberState::Approved,
            Zone::Graveyard,
            None,
        );
        let identity = member.identity;
        let _group_id =
            push_approved_staged(&mut state, vec![member], BatchDeliveryStage::Delivering);
        {
            let owner = state
                .resolution_stack
                .active_batch_delivery_mut()
                .expect("staged owner");
            owner.staged.as_mut().unwrap().cursor = 0;
            owner.paused_current = Some(PendingZoneChangeDelivery {
                terminal_completion: Some(ZoneMoveCompletion::Prevented),
                ..PendingZoneChangeDelivery::new(
                    identity,
                    ProposedEvent::zone_change(creature, Zone::Battlefield, Zone::Graveyard, None),
                )
            });
            owner.completion = Some(BatchCompletion::ReturnAsAuraNoTargetComplete {
                source_id: creature,
            });
        }
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let mut events = Vec::new();
        drain_pending_batch_deliveries(&mut state, &mut events);
        assert!(
            state.active_batch_delivery().is_none(),
            "the pause reconciliation and settlement both complete"
        );
        let completions = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::EffectResolved { source_id, .. } if *source_id == creature
                )
            })
            .count();
        assert_eq!(completions, 1, "the deduped sweep does not panic or rerun");
    }

    #[test]
    fn bottom_arrangement_submission_sets_submitted_then_delivers() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let p = library_card(&mut state, 10);
        let top_a = graveyard_card(&mut state, 1);
        let top_b = graveyard_card(&mut state, 2);
        let bottom_a = graveyard_card(&mut state, 3);
        let bottom_b = graveyard_card(&mut state, 4);
        let members = [top_a, top_b]
            .into_iter()
            .map(|id| {
                staged_member(
                    &state,
                    id,
                    Some(approved_library_event(&state, id, LibraryPosition::Top)),
                    StagedBatchMemberState::Approved,
                    Zone::Graveyard,
                    None,
                )
            })
            .chain([bottom_a, bottom_b].into_iter().map(|id| {
                staged_member(
                    &state,
                    id,
                    Some(approved_library_event(&state, id, LibraryPosition::Bottom)),
                    StagedBatchMemberState::Approved,
                    Zone::Graveyard,
                    None,
                )
            }))
            .collect();
        let group_id = push_approved_staged(&mut state, members, BatchDeliveryStage::Approving);
        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        assert!(publish_next_staged_arrangement(&mut state, &mut owner).is_some());
        put_owner(&mut state, owner);
        let (top_cards, top_count) = arrangement_prompt(&state);
        let mut events = Vec::new();
        submit_staged_batch_arrangement(
            &mut state,
            group_id,
            PlayerId(0),
            &top_cards,
            top_count,
            DigRestSplitScope::OrderOnly,
            &[top_cards[1], top_cards[0]],
            &mut events,
        )
        .expect("top permutation");
        {
            let staged = state
                .active_batch_delivery()
                .expect("the bottom prompt keeps the batch parked")
                .staged
                .as_ref()
                .unwrap();
            assert_eq!(
                staged.arrangements[0].status,
                StagedArrangementStatus::Submitted,
                "the answered group is final"
            );
            assert_eq!(
                staged.arrangements[0]
                    .batch
                    .members
                    .iter()
                    .map(|member| member.identity.object_id)
                    .collect::<Vec<_>>(),
                [top_cards[1], top_cards[0]]
            );
        }
        let (bottom_cards, bottom_top_count) = arrangement_prompt(&state);
        assert_eq!(bottom_top_count, 0, "a Bottom group is all bottom");
        submit_staged_batch_arrangement(
            &mut state,
            group_id,
            PlayerId(0),
            &bottom_cards,
            bottom_top_count,
            DigRestSplitScope::OrderOnly,
            &[bottom_cards[1], bottom_cards[0]],
            &mut events,
        )
        .expect("bottom permutation");
        assert!(state.active_batch_delivery().is_none());
        let library: Vec<ObjectId> = state.players[0].library.iter().copied().collect();
        assert_eq!(
            library,
            [
                top_cards[1],
                top_cards[0],
                p,
                bottom_cards[1],
                bottom_cards[0]
            ]
        );
    }

    #[test]
    fn legacy_staged_absent_batch_resumes_the_old_path() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let milled = library_card(&mut state, 10);
        let request = staged_request(&state, milled, Zone::Graveyard, None);
        let group = crate::game::triggers::allocate_logical_zone_change_group(
            &mut state,
            &ZoneChangeAnnouncement::all(&[milled], Zone::Graveyard),
        );
        state.push_batch_delivery(PendingBatchDeliveries {
            library_reorder: None,
            component_delivery_parent: None,
            logical_zone_change_group: group,
            paused_current: None,
            remaining: vec![milled],
            destination: Zone::Graveyard,
            source_id: None,
            enter_tapped: EtbTapState::Unspecified,
            exile_tracking: ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: vec![request],
            attempted: vec![milled],
            zone_change_record_start: state.zone_changes_this_turn.len(),
            deferred_events: Vec::new(),
            staged: None,
            pre_entry_battlefield: None,
        });
        let mut events = Vec::new();
        drain_pending_batch_deliveries(&mut state, &mut events);
        assert!(state.active_batch_delivery().is_none());
        assert_eq!(state.objects[&milled].zone, Zone::Graveyard);
    }

    #[test]
    fn stale_incarnation_and_unprompted_submissions_reject() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let b = graveyard_card(&mut state, 2);
        let group_id = replacement_origin_group(&mut state, &[a, b], LibraryPosition::Bottom);
        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        assert!(publish_next_staged_arrangement(&mut state, &mut owner).is_some());
        put_owner(&mut state, owner);
        let (offered, top_count) = arrangement_prompt(&state);
        let mut events = Vec::new();
        // Stale incarnation: the offered object moves before the answer.
        crate::game::zones::move_to_zone(&mut state, b, Zone::Exile, &mut events);
        assert!(submit_staged_batch_arrangement(
            &mut state,
            group_id,
            PlayerId(0),
            &offered,
            top_count,
            DigRestSplitScope::OrderOnly,
            &offered,
            &mut events,
        )
        .is_err());
        assert!(state.active_batch_delivery().is_some());
        // A delivered-stage batch is not taking arrangement submissions.
        {
            let owner = state
                .resolution_stack
                .active_batch_delivery_mut()
                .expect("staged owner");
            owner.staged.as_mut().unwrap().stage = BatchDeliveryStage::Delivering;
        }
        assert!(submit_staged_batch_arrangement(
            &mut state,
            group_id,
            PlayerId(0),
            &offered,
            top_count,
            DigRestSplitScope::OrderOnly,
            &offered,
            &mut events,
        )
        .is_err());
    }

    #[test]
    fn zero_group_batch_prompts_nothing() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        let a = graveyard_card(&mut state, 1);
        let member = staged_member(
            &state,
            a,
            Some(ProposedEvent::zone_change(
                a,
                Zone::Graveyard,
                Zone::Graveyard,
                None,
            )),
            StagedBatchMemberState::Approved,
            Zone::Graveyard,
            None,
        );
        let group_id =
            push_approved_staged(&mut state, vec![member], BatchDeliveryStage::Approving);
        let mut owner = take_owner(&mut state, group_id);
        begin_staged_arrangement(&state, &mut owner);
        assert!(owner.staged.as_ref().unwrap().arrangements.is_empty());
        assert_eq!(
            owner.staged.as_ref().unwrap().stage,
            BatchDeliveryStage::Delivering
        );
        assert!(publish_next_staged_arrangement(&mut state, &mut owner).is_none());
        put_owner(&mut state, owner);
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    #[test]
    fn settlement_records_prevented_terminals_once_and_dedupes_a_paused_terminal() {
        let mut state = GameState::new_two_player(42);
        effect_source(&mut state);
        // A battlefield-origin member that is prevented stays on the field.
        let creature = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Prevented creature".to_string(),
            Zone::Battlefield,
        );
        let moved = graveyard_card(&mut state, 2);
        let mut prevented = staged_member(
            &state,
            creature,
            None,
            StagedBatchMemberState::Terminal,
            Zone::Graveyard,
            None,
        );
        prevented.terminal = Some(ZoneMoveCompletion::Prevented);
        let mut delivered = staged_member(
            &state,
            moved,
            Some(approved_library_event(
                &state,
                moved,
                LibraryPosition::Bottom,
            )),
            StagedBatchMemberState::Terminal,
            Zone::Graveyard,
            None,
        );
        delivered.terminal = Some(ZoneMoveCompletion::Moved);
        let _group_id = push_approved_staged(
            &mut state,
            vec![prevented, delivered],
            BatchDeliveryStage::Delivering,
        );
        {
            let owner = state
                .resolution_stack
                .active_batch_delivery_mut()
                .expect("staged owner");
            let group = &mut owner.logical_zone_change_group;
            group
                .record_delivery_completion(creature, ZoneMoveCompletion::Prevented)
                .expect("first recording");
            group
                .record_delivery_completion(moved, ZoneMoveCompletion::Remained)
                .expect("paused terminal recorded before settlement");
        }
        let pending = state
            .resolution_stack
            .take_active_batch_delivery()
            .unwrap()
            .unwrap();
        let mut events = Vec::new();
        settle_batch_owner(&mut state, pending, Vec::new(), &mut events);
        assert!(state.active_batch_delivery().is_none(), "the owner retires");
    }

    /// D10: the staged Destroy terminal mapping. `CreatureDestroyed` is emitted
    /// exactly once for an outer-approved member with a non-abandoned terminal
    /// (Moved, Remained, inner Prevented) and never for an outer redirect,
    /// outer prevention, pre-proposal guard or abandoned member; settlement
    /// publishes the same set as `settled_destroyed`.
    #[test]
    fn d10_staged_destroy_terminal_mapping_and_creature_destroyed() {
        fn battlefield_object(state: &mut GameState, card: u64, name: &str) -> ObjectId {
            create_object(
                state,
                CardId(card),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            )
        }

        fn destroyed_count(events: &[GameEvent], id: ObjectId) -> usize {
            events
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        GameEvent::CreatureDestroyed { object_id, .. } if *object_id == id
                    )
                })
                .count()
        }

        let mut state = GameState::new_two_player(42);
        let source = effect_source(&mut state);
        let outer_redirect = battlefield_object(&mut state, 701, "Outer redirect");
        let outer_prevented = battlefield_object(&mut state, 702, "Outer prevented");
        let inner_prevented = battlefield_object(&mut state, 703, "Inner prevented");
        let moved = battlefield_object(&mut state, 704, "Moved");
        let remained = battlefield_object(&mut state, 705, "Remained");
        let guarded = battlefield_object(&mut state, 706, "Guarded");
        let abandoned = battlefield_object(&mut state, 707, "Abandoned");
        let announced = [
            outer_redirect,
            outer_prevented,
            inner_prevented,
            moved,
            remained,
            guarded,
            abandoned,
        ];
        let requests: Vec<ZoneMoveRequest> = announced
            .iter()
            .map(|id| ZoneMoveRequest::effect(*id, Zone::Graveyard, source))
            .collect();
        let group = crate::game::triggers::allocate_logical_zone_change_group(
            &mut state,
            &ZoneChangeAnnouncement::all(&announced, Zone::Graveyard),
        );
        let mut staged = new_staged_batch(&state, &requests, Vec::new());
        for member in &mut staged.members {
            member.operation = StagedMemberOperation::Destroy(StagedDestroyOperation {
                source: Some(source),
                cant_regenerate: false,
                outer: StagedDestroyOuterApproval::Unapproved,
            });
        }
        let mut owner = new_staged_owner(&state, &requests, group, staged, None);
        let mut events = Vec::new();

        // CR 614.6: the outer Destroy replacement redirected straight to a
        // zone change. It is the final event and never sets the approval flag.
        record_staged_member_approval(
            &mut owner,
            0,
            ProposedEvent::zone_change(
                outer_redirect,
                Zone::Battlefield,
                Zone::Exile,
                Some(source),
            ),
        );
        mark_staged_member_terminal(
            &mut state,
            &mut owner,
            0,
            ZoneMoveCompletion::Moved,
            &mut events,
        );

        // Outer Prevented (regeneration / shield counter / Umbra): terminal
        // Prevented, no approval, no `CreatureDestroyed`.
        mark_staged_member_terminal(
            &mut state,
            &mut owner,
            1,
            ZoneMoveCompletion::Prevented,
            &mut events,
        );

        let approved_destroy = |object_id| ProposedEvent::Destroy {
            object_id,
            source: Some(source),
            cant_regenerate: false,
            applied: HashSet::new(),
        };
        // Inner Prevented: the outer Destroy was approved, so the singleton
        // rule still emits one `CreatureDestroyed` (F16 preserved).
        approve_staged_destroy_outer(&mut owner, 2, approved_destroy(inner_prevented));
        mark_staged_member_terminal(
            &mut state,
            &mut owner,
            2,
            ZoneMoveCompletion::Prevented,
            &mut events,
        );

        // Inner Execute redirected back to the battlefield: terminal Remained,
        // but the outer approval still emits one `CreatureDestroyed`.
        approve_staged_destroy_outer(&mut owner, 3, approved_destroy(moved));
        mark_staged_member_terminal(
            &mut state,
            &mut owner,
            3,
            ZoneMoveCompletion::Moved,
            &mut events,
        );
        approve_staged_destroy_outer(&mut owner, 4, approved_destroy(remained));
        mark_staged_member_terminal(
            &mut state,
            &mut owner,
            4,
            ZoneMoveCompletion::Remained,
            &mut events,
        );

        // Guard Remained: no proposal was ever made, so no event.
        mark_staged_member_terminal(
            &mut state,
            &mut owner,
            5,
            ZoneMoveCompletion::Remained,
            &mut events,
        );

        // An abandoned member is excluded even when the outer was approved.
        approve_staged_destroy_outer(&mut owner, 6, approved_destroy(abandoned));
        {
            let member = &mut owner.staged.as_mut().unwrap().members[6];
            member.terminal = Some(ZoneMoveCompletion::Moved);
            member.state = StagedBatchMemberState::Abandoned;
            member.approved_outer = None;
        }

        for id in [outer_redirect, outer_prevented, guarded, abandoned] {
            assert_eq!(
                destroyed_count(&events, id),
                0,
                "no CreatureDestroyed for a non-approved or abandoned terminal"
            );
        }
        for id in [inner_prevented, moved, remained] {
            assert_eq!(
                destroyed_count(&events, id),
                1,
                "exactly one CreatureDestroyed for an outer-approved non-abandoned terminal"
            );
        }
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::CreatureDestroyed { .. }))
                .count(),
            3
        );

        let members = owner.staged.as_ref().unwrap().members.clone();
        let mut completion = BatchCompletion::DestroyPopulationSettled {
            ability: Box::new(ResolvedAbility::new(
                Effect::DestroyAll {
                    target: TargetFilter::None,
                    cant_regenerate: false,
                },
                vec![],
                source,
                PlayerId(0),
            )),
            pending_return_result_producer: None,
            settled_destroyed: None,
        };
        crate::types::game_state::settle_batch_delivery_outcome(
            &mut completion,
            &state,
            &owner.logical_zone_change_group,
            &members,
        );
        let BatchCompletion::DestroyPopulationSettled {
            settled_destroyed, ..
        } = completion
        else {
            panic!("destroy completion retains its variant");
        };
        assert_eq!(
            settled_destroyed.expect("settlement fills the payload"),
            vec![inner_prevented, moved, remained],
            "settled_destroyed is the same outer-approved, non-abandoned set"
        );

        // The pre-proposal guard: an indestructible member is `Remained` before
        // the outer `Destroy` is ever proposed.
        let mut guard_state = GameState::new_two_player(42);
        let guard_source = effect_source(&mut guard_state);
        let titan = battlefield_object(&mut guard_state, 708, "Adamant Titan");
        guard_state
            .objects
            .get_mut(&titan)
            .unwrap()
            .keywords
            .push(Keyword::Indestructible);
        let guard_requests = vec![ZoneMoveRequest::effect(
            titan,
            Zone::Graveyard,
            guard_source,
        )];
        let guard_group = crate::game::triggers::allocate_logical_zone_change_group(
            &mut guard_state,
            &ZoneChangeAnnouncement::all(&[titan], Zone::Graveyard),
        );
        let mut guard_staged = new_staged_batch(&guard_state, &guard_requests, Vec::new());
        let operation = StagedDestroyOperation {
            source: Some(guard_source),
            cant_regenerate: false,
            outer: StagedDestroyOuterApproval::Unapproved,
        };
        guard_staged.members[0].operation = StagedMemberOperation::Destroy(operation);
        let mut guard_owner = new_staged_owner(
            &guard_state,
            &guard_requests,
            guard_group,
            guard_staged,
            None,
        );
        let guard_member = guard_owner.staged.as_ref().unwrap().members[0].clone();
        let mut guard_events = Vec::new();
        assert_eq!(
            consult_staged_destroy_outer(
                &mut guard_state,
                &mut guard_owner,
                &mut guard_events,
                guard_member,
                operation,
            ),
            StagedConsult::Continue
        );
        let guard_member = &guard_owner.staged.as_ref().unwrap().members[0];
        assert_eq!(
            guard_member.terminal,
            Some(ZoneMoveCompletion::Remained),
            "the guard is a Remained terminal, not a destruction"
        );
        assert!(matches!(
            guard_member.operation,
            StagedMemberOperation::Destroy(StagedDestroyOperation {
                outer: StagedDestroyOuterApproval::Unapproved,
                ..
            })
        ));
        assert!(guard_events.is_empty());
    }
}

#[cfg(test)]
mod entry_attack_seat_frame_tests {
    //! R16. CR 508.4 + CR 614.12a + CR 603.6d: an attacking put that no logical
    //! owner resumes, whose counter step of another kind pauses before the
    //! entrant's as-enters roll. The owed seat lives on the entry's custody
    //! record, the seat frame parked beneath the move's child stack takes it once
    //! the entry has completed, and the counter step's own tail does not seat it
    //! a second time. No printed no-owner put carries an off-kind counter with no
    //! pre-move prompt, so this synthetic put stands in for that route; Grim
    //! Reaper, Lethal Legionnaire is the nearest printed card (an owner's route).
    use super::*;
    use crate::game::combat::AttackTarget;
    use crate::game::scenario::{GameRunner, GameScenario, P0, P1};
    use crate::types::actions::GameAction;
    use crate::types::phase::Phase;
    use crate::types::resolution::{FrameKind, ResolutionFrame};

    const DOUBLING_SEASON: &str = "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.\nIf an effect would put one or more counters on a permanent you control, it puts twice that many of those counters on that permanent instead.";
    const WINDING_CONSTRICTOR: &str = "If one or more counters would be put on an artifact or creature you control, that many plus one of each of those kinds of counters are put on that permanent instead.\nIf you would get one or more counters, you get that many plus one of each of those kinds of counters instead.";
    const HAMMER_JAMMER: &str = "As this creature enters, roll a six-sided die. This creature enters with a number of +1/+1 counters on it equal to the result.\nWhenever you roll a die, remove all +1/+1 counters from this creature, then put a number of +1/+1 counters on it equal to the result.";
    const HYDRADOODLE: &str = "As this creature enters, roll X six-sided dice. This creature enters with a number of +1/+1 counters on it equal to the total of those results.\nReach, trample";
    const GLORIOUS_ANTHEM: &str = "Creatures you control get +1/+1.";

    /// P0's vanilla attacker has attacked P1, with Doubling Season, Winding
    /// Constrictor, Glorious Anthem (so a printed 0/0 entrant with no +1/+1
    /// counters survives to be seated, CR 704.5f), and `entrant` in P0's
    /// graveyard.
    fn declared_board(name: &str, oracle: &str) -> (GameRunner, ObjectId, ObjectId) {
        let mut scenario = GameScenario::new_n_player(2, 7);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_enchantment_from_oracle(P0, "Doubling Season", DOUBLING_SEASON);
        scenario.add_creature_from_oracle(P0, "Winding Constrictor", 2, 3, WINDING_CONSTRICTOR);
        scenario.add_enchantment_from_oracle(P0, "Glorious Anthem", GLORIOUS_ANTHEM);
        let attacker = scenario.add_vanilla(P0, 2, 2);
        let entrant = scenario
            .add_creature_to_graveyard(P0, name, 0, 0)
            .from_oracle_text(oracle)
            .id();
        let mut runner = scenario.build();
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
            .expect("the attack is declared");
        (runner, attacker, entrant)
    }

    fn attack_records(state: &GameState, id: ObjectId) -> usize {
        state.combat.as_ref().map_or(0, |combat| {
            combat
                .attackers
                .iter()
                .filter(|attacker| attacker.object_id == id)
                .count()
        })
    }

    /// Put `entrant` onto the battlefield tapped and attacking with a finality
    /// counter, seated by a seat frame, then answer every counter prompt.
    fn put_attacking_and_settle(name: &str, oracle: &str) {
        let (mut runner, attacker, entrant) = declared_board(name, oracle);
        let state = runner.state_mut();
        let attack_seat = PausedEntryAttackSeat::seat_frame(state);
        let mut request = ZoneMoveRequest::effect(entrant, Zone::Battlefield, attacker);
        request.mods.enter_tapped = EtbTapState::Tapped;
        request.mods.enters_attacking = true;
        request.mods.enter_with_counters = vec![(CounterType::Finality, 1)];
        let mut events = Vec::new();
        let result = move_object_with_attack_seat(state, request, attack_seat, &[], &mut events);
        assert!(
            matches!(result, ZoneMoveTerminalResult::NeedsChoice(_)),
            "{name}: the finality counter's placement pauses"
        );
        // Reach: the seat frame is parked beneath the counter pause's child
        // stack, and the custody record carries the owed seat.
        let frames: Vec<FrameKind> = state
            .resolution_stack
            .iter()
            .map(ResolutionFrame::kind)
            .collect();
        assert_eq!(
            frames.first(),
            Some(&FrameKind::EntryAttackSeat),
            "{name}: {frames:?}"
        );
        assert!(
            state
                .deferred_entry_events
                .iter()
                .any(|parked| parked.entry_attack.is_some()),
            "{name}: the seat is owed on the record"
        );
        assert_eq!(attack_records(state, entrant), 0, "{name}");
        // Answer each counter prompt; the parked frames resume at the next
        // priority pass, as a paused owner's do.
        for _ in 0..12 {
            let action = match &runner.state().waiting_for {
                WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
                WaitingFor::Priority { .. } if !runner.state().resolution_stack.is_empty() => {
                    GameAction::PassPriority
                }
                _ => break,
            };
            runner.act(action).expect("the action is accepted");
        }
        let state = runner.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "{name}: {:?}",
            state.waiting_for
        );
        assert_eq!(state.objects[&entrant].zone, Zone::Battlefield, "{name}");
        assert_eq!(
            attack_records(state, entrant),
            1,
            "{name}: seated exactly once"
        );
        assert!(
            !state
                .resolution_stack
                .iter()
                .any(|frame| frame.kind() == FrameKind::EntryAttackSeat),
            "{name}: the seat frame retired"
        );
    }

    #[test]
    fn an_owed_seat_at_a_counter_pause_is_seated_once() {
        // The roll's chain pauses again on its own +1/+1 placement.
        put_attacking_and_settle("Hammer Jammer", HAMMER_JAMMER);
        // X is 0 off the stack: the chain rolls no dice and completes inline.
        put_attacking_and_settle("Hydradoodle", HYDRADOODLE);
    }
}

/// CR 111.8 + CR 400.6: the effect-driven funnel
/// (`execute_zone_move_with_applied_terminal`) must refuse the same
/// object-level no-ops the pipeline entry (`move_object_with_terminal`) and the
/// zone primitive already refuse, before it seeds entry counters or consults a
/// replacement. These are the seam tests; the production entry (Ephemerate on a
/// Spike Feeder token) is pinned in
/// `tests/integration/ephemerate_token_no_entry.rs`.
#[cfg(test)]
mod effect_driven_entry_noop_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::identifiers::CardId;

    const SPIKE_FEEDER_ENTER: &str = "Spike Feeder enters with two +1/+1 counters on it.";

    /// A Spike Feeder-shaped object: `zone` is where the move starts, and its
    /// parsed "enters with two +1/+1 counters" definition is installed so the
    /// funnel would seed those counters on an unguarded Battlefield proposal.
    fn spike_feeder(state: &mut GameState, zone: Zone, is_token: bool) -> ObjectId {
        let id = create_object(
            state,
            CardId(1),
            PlayerId(0),
            "Spike Feeder".to_string(),
            zone,
        );
        let object = state.objects.get_mut(&id).unwrap();
        object.is_token = is_token;
        object.replacement_definitions.push(
            crate::parser::oracle_replacement::parse_replacement_line(
                SPIKE_FEEDER_ENTER,
                "Spike Feeder",
            )
            .expect("the enters-with line parses to a replacement"),
        );
        id
    }

    fn move_to(
        state: &mut GameState,
        id: ObjectId,
        from: Zone,
        to: Zone,
    ) -> (ZoneMoveResult, Vec<GameEvent>) {
        let mut events = Vec::new();
        let result = execute_zone_move(
            state,
            id,
            from,
            to,
            ObjectId(100),
            None,
            false,
            EtbTapState::Unspecified,
            false,
            None,
            &[],
            None,
            false,
            None,
            None,
            &mut events,
        );
        (result, events)
    }

    fn counters(state: &GameState, id: ObjectId) -> u32 {
        state.objects[&id]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    }

    /// Red at base: the funnel consulted the exiled token's own `Moved`
    /// definition and emitted `ReplacementApplied` for a return CR 111.8
    /// refuses.
    #[test]
    fn r4_exiled_token_return_consults_nothing() {
        let mut state = GameState::new_two_player(42);
        let id = spike_feeder(&mut state, Zone::Exile, true);

        let (result, events) = move_to(&mut state, id, Zone::Exile, Zone::Battlefield);

        assert!(matches!(result, ZoneMoveResult::Done), "the move completed");
        assert_eq!(
            state.objects[&id].zone,
            Zone::Exile,
            "CR 111.8: the token stays in exile"
        );
        assert!(events.is_empty(), "no replacement is consulted: {events:?}");
        assert_eq!(counters(&state, id), 0);
    }

    /// Positive reach-guard for R4: the same fixture and call with a card does
    /// reach the replacement and the entry.
    #[test]
    fn r4_positive_card_enters_with_counters_from_exile() {
        let mut state = GameState::new_two_player(42);
        let id = spike_feeder(&mut state, Zone::Exile, false);

        let (result, events) = move_to(&mut state, id, Zone::Exile, Zone::Battlefield);

        assert!(matches!(result, ZoneMoveResult::Done), "the move completed");
        assert_eq!(state.objects[&id].zone, Zone::Battlefield);
        assert_eq!(counters(&state, id), 2, "CR 614.1c: enters with two");
        assert!(events
            .iter()
            .any(|event| matches!(event, GameEvent::CounterAdded { .. })));
    }

    /// Red at base: Battlefield -> Battlefield is not a zone change (CR 400.6),
    /// yet the funnel re-applied the enters-with counters.
    #[test]
    fn r5_battlefield_to_battlefield_token_adds_no_counters() {
        let mut state = GameState::new_two_player(42);
        let id = spike_feeder(&mut state, Zone::Battlefield, true);
        // Seed what the def placed on entry, so "stays 2" is distinguishable
        // from the base's 4.
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .counters
            .insert(CounterType::Plus1Plus1, 2);
        let incarnation = state.objects[&id].incarnation;

        let (result, events) = move_to(&mut state, id, Zone::Battlefield, Zone::Battlefield);

        assert!(matches!(result, ZoneMoveResult::Done), "the move completed");
        assert_eq!(counters(&state, id), 2, "CR 400.6: no second entry");
        assert!(events.is_empty(), "no entry happens: {events:?}");
        assert_eq!(
            state.objects[&id].incarnation, incarnation,
            "the object never became a new object (CR 400.7)"
        );
    }

    /// Positive reach-guard for R5: the same object and definition still apply
    /// on a real entry from hand.
    #[test]
    fn r5_positive_same_fixture_hand_to_battlefield() {
        let mut state = GameState::new_two_player(42);
        // A card, not a token: CR 111.8 keeps a token outside the battlefield
        // from entering, which is R4's half, not this reach guard's.
        let id = spike_feeder(&mut state, Zone::Hand, false);

        let (result, events) = move_to(&mut state, id, Zone::Hand, Zone::Battlefield);

        assert!(matches!(result, ZoneMoveResult::Done), "the move completed");
        assert_eq!(state.objects[&id].zone, Zone::Battlefield);
        assert_eq!(counters(&state, id), 2);
        assert!(events
            .iter()
            .any(|event| matches!(event, GameEvent::CounterAdded { .. })));
    }

    /// Preservation row (green at base): the CR 111.7 stack carve-out still
    /// lets a stack-resident token move.
    #[test]
    fn r6_token_with_stack_residency_still_moves() {
        let mut state = GameState::new_two_player(42);
        let id = spike_feeder(&mut state, Zone::Stack, true);

        let (result, events) = move_to(&mut state, id, Zone::Stack, Zone::Exile);

        assert!(matches!(result, ZoneMoveResult::Done), "the move completed");
        assert_eq!(state.objects[&id].zone, Zone::Exile);
        assert!(events
            .iter()
            .any(|event| matches!(event, GameEvent::ZoneChanged { .. })));
    }

    /// Preservation row (green at base): a copy of a card off the battlefield is
    /// not a token, so the guard leaves it alone (CR 707.10a is an SBA).
    #[test]
    fn r7_copy_of_card_off_battlefield_still_moves() {
        let mut state = GameState::new_two_player(42);
        let id = spike_feeder(&mut state, Zone::Graveyard, false);
        state.objects.get_mut(&id).unwrap().is_copy = true;

        let (result, events) = move_to(&mut state, id, Zone::Graveyard, Zone::Battlefield);

        assert!(matches!(result, ZoneMoveResult::Done), "the move completed");
        assert_eq!(state.objects[&id].zone, Zone::Battlefield);
        assert!(events
            .iter()
            .any(|event| matches!(event, GameEvent::ZoneChanged { .. })));
    }

    /// The absent-object early return is unchanged.
    #[test]
    fn r8_absent_object_stays_remained() {
        let mut state = GameState::new_two_player(42);

        let (result, events) = move_to(&mut state, ObjectId(999), Zone::Exile, Zone::Battlefield);

        assert!(matches!(result, ZoneMoveResult::Done), "the move completed");
        assert!(events.is_empty());
    }
}

#[cfg(test)]
mod simultaneous_entry_tests {
    //! CR 603.6a + CR 603.6d + CR 614.12a: the publication of a simultaneous
    //! zone change's prospective entrants while one member is delivered inline,
    //! and the read of a parked owner's change from its frame.
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::EntryAttackDestination;
    use crate::types::game_state::{LiminalEntrant, LiminalEntry, MeldSelection, TokenProjection};
    use crate::types::identifiers::CardId;
    use crate::types::resolution::ResolutionFrame;

    /// U-C2. Inside a member's delivery the change's entrants are published and
    /// a nested change restores them when it returns; outside every delivery
    /// they are empty; a parked batch owner answers for its paused member only.
    /// The nested restore has no printed route (no roller's continuation runs a
    /// simultaneous change), so it is covered here alone.
    #[test]
    fn simultaneous_entrants_come_from_the_publication_or_the_parked_owner() {
        let mut state = GameState::new_two_player(42);
        let [a, b, c] = [1, 2, 3].map(|n| {
            create_object(
                &mut state,
                CardId(n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Hand,
            )
        });
        let group = state.allocate_logical_zone_change_group(&ZoneChangeAnnouncement::all(
            &[a, b],
            Zone::Battlefield,
        ));
        let empty = state.allocate_logical_zone_change_group(&[]);

        let mut nested_entrants = SimultaneousEntrants::of(&empty);
        let (outer, nested, restored) =
            SimultaneousEntrants::of(&group).deliver_member(&mut state, b, |state| {
                let outer = simultaneous_entrants_of(state, b);
                let nested = nested_entrants
                    .deliver_member(state, b, |state| simultaneous_entrants_of(state, b));
                (outer, nested, simultaneous_entrants_of(state, b))
            });
        assert_eq!(outer, vec![a, b]);
        assert!(nested.is_empty(), "the nested change publishes its own");
        assert_eq!(restored, vec![a, b], "the outer publication is restored");
        assert!(
            state.active_simultaneous_entrants.is_empty(),
            "nothing is published after the delivery returns"
        );
        assert!(simultaneous_entrants_of(&state, b).is_empty());

        let paused = PendingZoneChangeDelivery::new(
            ObjectIncarnationRef::from_object(&state.objects[&b]),
            ProposedEvent::zone_change(b, Zone::Hand, Zone::Battlefield, None),
        );
        state
            .resolution_stack
            .push_inner(ResolutionFrame::BatchDelivery(Box::new(
                PendingBatchDeliveries {
                    library_reorder: None,
                    component_delivery_parent: None,
                    logical_zone_change_group: group,
                    paused_current: Some(paused),
                    remaining: Vec::new(),
                    destination: Zone::Battlefield,
                    source_id: None,
                    enter_tapped: EtbTapState::Unspecified,
                    exile_tracking: ZoneDeliveryExileTracking::None,
                    library_placement: None,
                    completion: None,
                    replacement_applied: HashSet::new(),
                    requests: Vec::new(),
                    attempted: Vec::new(),
                    zone_change_record_start: 0,
                    deferred_events: Vec::new(),
                    staged: None,
                    pre_entry_battlefield: None,
                },
            )));
        assert_eq!(simultaneous_entrants_of(&state, b), vec![a, b]);
        assert!(
            simultaneous_entrants_of(&state, a).is_empty(),
            "the parked owner answers for its paused member"
        );
        assert!(simultaneous_entrants_of(&state, c).is_empty());
    }

    /// L2. A delivery loop's one entrant list is published for each member it
    /// delivers: every member reads the change's entrants from that same
    /// allocation, the loop gets it back after each member, and a nested
    /// change publishes its own list and restores the loop's.
    #[test]
    fn one_entrant_list_is_published_for_every_member_without_a_rebuild() {
        let mut state = GameState::new_two_player(42);
        let members = [1, 2, 3].map(|n| {
            create_object(
                &mut state,
                CardId(n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Hand,
            )
        });
        let group = state.allocate_logical_zone_change_group(&ZoneChangeAnnouncement::all(
            &members,
            Zone::Battlefield,
        ));
        let empty = state.allocate_logical_zone_change_group(&[]);
        let mut entrants = SimultaneousEntrants::of(&group);
        let mut nested_entrants = SimultaneousEntrants::of(&empty);
        let allocation = entrants.entrants.as_ptr();

        for member in members {
            let (published, during, nested, restored) =
                entrants.deliver_member(&mut state, member, |state| {
                    let during = state.active_simultaneous_entrants.as_ptr();
                    let published = simultaneous_entrants_of(state, member);
                    let nested = nested_entrants.deliver_member(state, member, |state| {
                        simultaneous_entrants_of(state, member)
                    });
                    let restored = state.active_simultaneous_entrants.as_ptr();
                    (published, during, nested, restored)
                });
            assert_eq!(published, members.to_vec(), "member {member:?} reads them");
            assert_eq!(
                during, allocation,
                "member {member:?} reads the loop's one list, not a rebuilt one"
            );
            assert!(nested.is_empty(), "the nested change publishes its own");
            assert_eq!(
                restored, allocation,
                "the nested change restores the loop's list"
            );
            assert_eq!(
                entrants.entrants.as_ptr(),
                allocation,
                "the loop gets the same list back after member {member:?}"
            );
            assert!(
                state.active_simultaneous_entrants.is_empty(),
                "nothing is published between members"
            );
        }
        assert_eq!(
            entrants.entrants,
            members.to_vec(),
            "the list is intact after the loop"
        );
    }

    /// CR 111.1 + CR 603.6a + CR 614.12: only a token's liminal entry names its
    /// event's entrants from its creating effect. A meld or transformed-entry
    /// projection is a card's entry, so a delivering change's publication names
    /// them, and outside one there are none.
    #[test]
    fn only_a_token_liminal_entry_names_its_entrants_from_its_creating_effect() {
        let mut state = GameState::new_two_player(42);
        let [a, b, c] = [1, 2, 3].map(|n| {
            create_object(
                &mut state,
                CardId(n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Hand,
            )
        });
        let group = state.allocate_logical_zone_change_group(&ZoneChangeAnnouncement::all(
            &[a, b],
            Zone::Battlefield,
        ));
        let meld = LiminalEntryKind::Meld {
            context: MeldSelection {
                source_id: b,
                partner_id: c,
                controller: PlayerId(0),
                expected_source: "Card 2".to_string(),
                expected_partner: "Card 3".to_string(),
                result: "Melded".to_string(),
                entry: Default::default(),
            },
            attack_target: None,
        };
        for kind in [
            LiminalEntryKind::Token,
            LiminalEntryKind::TransformedEntry,
            meld,
        ] {
            let is_token = matches!(kind, LiminalEntryKind::Token);
            let what = format!("{kind:?}");
            let projected = state.objects[&b].clone();
            let object = if is_token {
                LiminalEntrant::Token(TokenProjection::materialize(projected))
            } else {
                LiminalEntrant::Card(projected)
            };
            state.liminal_entries.insert(
                b,
                LiminalEntry {
                    blocking_attacker: None,
                    copy_settlement: None,
                    object,
                    name: "Card 2".to_string(),
                    source_id: b,
                    controller: PlayerId(0),
                    enters_attacking: false,
                    attack_destination: EntryAttackDestination::AnyDefender,
                    attach_to: None,
                    sacrifice_at: None,
                    remaining_count: 0,
                    created_ids: vec![c],
                    copy_resume: None,
                    spec_resume: None,
                    enter_tapped: EtbTapState::Unspecified,
                    enter_with_counters: Vec::new(),
                    kind,
                    replacement_applied: HashSet::new(),
                },
            );
            let published =
                SimultaneousEntrants::of(&group)
                    .deliver_member(&mut state, b, |state| simultaneous_entrants_of(state, b));
            let outside = simultaneous_entrants_of(&state, b);
            if is_token {
                assert_eq!(
                    published,
                    vec![c, b],
                    "{what}: its creating effect's tokens"
                );
                assert_eq!(outside, vec![c, b], "{what}: with no change delivering it");
            } else {
                assert_eq!(published, vec![a, b], "{what}: the delivering change's");
                assert!(outside.is_empty(), "{what}: no change delivers it");
            }
        }
    }
}

#[cfg(test)]
mod library_reorder_carrier_tests {
    use super::*;
    use crate::game::zones::{create_object, LibraryReorderOperation};
    use crate::types::game_state::BatchCompletion;
    use crate::types::identifiers::CardId;

    /// CR 701.20d + CR 616.1: a library placement that paused on a replacement
    /// ordering choice still owes its whole-library reorder. The operation rides
    /// the batch resume carrier and settles when the drain completes the
    /// instruction — before the completion (cleanup / continuation) runs, which
    /// this witness pins by clearing one member's reveal inside the completion.
    #[test]
    fn paused_library_reorder_settles_before_the_batch_completion() {
        let mut state = GameState::new_two_player(42);
        let top = create_object(
            &mut state,
            CardId(92001),
            PlayerId(0),
            "Reorder A".to_string(),
            Zone::Library,
        );
        let bottom = create_object(
            &mut state,
            CardId(92002),
            PlayerId(0),
            "Reorder B".to_string(),
            Zone::Library,
        );
        state.library_of_mut(PlayerId(0)).push_back(top);
        state.library_of_mut(PlayerId(0)).push_back(bottom);
        state.revealed_cards.insert(top);
        state.revealed_cards.insert(bottom);
        let top_incarnation = state.objects[&top].incarnation;
        let bottom_incarnation = state.objects[&bottom].incarnation;

        // The paused delivery's completed arrangement (a genuine reorder).
        let reorder = LibraryReorderOperation::begin(&state, &[top, bottom]);
        let reversed: im::Vector<ObjectId> = state
            .library_of(PlayerId(0))
            .iter()
            .rev()
            .copied()
            .collect();
        *state.library_of_mut(PlayerId(0)) = reversed;

        let logical_zone_change_group =
            crate::game::triggers::allocate_logical_zone_change_group(&mut state, &[]);
        state.push_batch_delivery(PendingBatchDeliveries {
            component_delivery_parent: None,
            staged: None,
            library_reorder: Some(reorder),
            logical_zone_change_group,
            paused_current: None,
            remaining: Vec::new(),
            destination: Zone::Library,
            source_id: None,
            enter_tapped: EtbTapState::Unspecified,
            exile_tracking: ZoneDeliveryExileTracking::None,
            library_placement: None,
            // CR 701.20d: this cleanup drops `top`'s public reveal. Settlement
            // must therefore run first or the retirement finds nothing.
            completion: Some(BatchCompletion::ManifestDreadCleanup {
                player: PlayerId(0),
                revealed: vec![top],
            }),
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: Vec::new(),
            zone_change_record_start: 0,
            deferred_events: Vec::new(),
            pre_entry_battlefield: None,
        });
        assert!(
            state.active_batch_delivery().is_some(),
            "reach guard: the paused carrier is the active batch"
        );

        let mut events = Vec::new();
        drain_pending_batch_deliveries(&mut state, &mut events);

        assert!(
            state.active_batch_delivery().is_none(),
            "the drained delivery settles its owner"
        );
        assert!(
            state.objects[&top].incarnation > top_incarnation,
            "CR 701.20d: the reordered member became a new object before cleanup ran"
        );
        assert!(
            state.objects[&bottom].incarnation > bottom_incarnation,
            "CR 701.20d: every reordered member becomes a new object"
        );
        assert!(
            !state.revealed_cards.contains(&bottom),
            "a member the completion did not touch is retired too"
        );
    }

    /// Library `[A, B]` owned by player 0. A's position is public
    /// (`revealed_cards`); B is revealed only by a stack-bound lease (CR 701.20a),
    /// which publishes its identity but not its library position.
    struct LeasedPile {
        state: GameState,
        source: ObjectId,
        a: ObjectId,
        b: ObjectId,
        incarnations: [u64; 2],
    }

    fn leased_pile() -> LeasedPile {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(92010),
            PlayerId(0),
            "Placement source".to_string(),
            Zone::Battlefield,
        );
        let a = create_object(
            &mut state,
            CardId(92011),
            PlayerId(0),
            "Pile A".to_string(),
            Zone::Library,
        );
        let b = create_object(
            &mut state,
            CardId(92012),
            PlayerId(0),
            "Pile B".to_string(),
            Zone::Library,
        );
        state.library_of_mut(PlayerId(0)).clear();
        state.library_of_mut(PlayerId(0)).push_back(a);
        state.library_of_mut(PlayerId(0)).push_back(b);
        state.revealed_cards.insert(a);
        state.grant_stack_bound_reveal(ObjectId(92019), &[b]);
        let incarnations = [state.objects[&a].incarnation, state.objects[&b].incarnation];
        LeasedPile {
            state,
            source,
            a,
            b,
            incarnations,
        }
    }

    /// The pile's bottom placement in the order `[B, A]`: B is already at the
    /// bottom, so its own delivery leaves it in place; A's delivery then shifts
    /// B up one slot. The per-card reorder retires the moved A but spares the
    /// shifted B, whose lease publishes no position — only the whole-arrangement
    /// settlement knows B was one of the cards this instruction reordered.
    fn bottom_requests(pile: &LeasedPile) -> Vec<ZoneMoveRequest> {
        [pile.b, pile.a]
            .into_iter()
            .map(|id| {
                ZoneMoveRequest::effect(id, Zone::Library, pile.source)
                    .at_library_position(LibraryPosition::Bottom)
            })
            .collect()
    }

    /// CR 701.20d: both members were reordered by the one instruction, so each
    /// stops being revealed — lease included — and becomes exactly one new
    /// object.
    fn assert_pile_settled(pile: &LeasedPile) {
        let state = &pile.state;
        assert_eq!(
            state
                .library_of(PlayerId(0))
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![pile.b, pile.a],
            "reach guard: the chosen bottom order was delivered"
        );
        for ((id, label), before) in [(pile.a, "A"), (pile.b, "B")]
            .into_iter()
            .zip(pile.incarnations)
        {
            assert_eq!(
                state.objects[&id].incarnation,
                before + 1,
                "{label} becomes exactly one new object"
            );
            assert!(
                !state.revealed_cards.contains(&id) && !state.holds_stack_bound_reveal(id),
                "{label} stops being revealed"
            );
        }
    }

    /// CR 701.20d: the synchronous delivery path settles the whole-arrangement
    /// reorder itself. Without that settlement B keeps its lease and its old
    /// occurrence.
    #[test]
    fn synchronous_placement_settles_a_member_only_the_arrangement_reordered() {
        let mut pile = leased_pile();
        let reorder = LibraryReorderOperation::begin(&pile.state, &[pile.b, pile.a]);
        let requests = bottom_requests(&pile);
        let mut events = Vec::new();
        let result = move_objects_simultaneously_settling_then(
            &mut pile.state,
            requests,
            Some(reorder),
            None,
            None,
            &mut events,
        );
        assert!(matches!(result, BatchMoveResult::Done));
        assert_pile_settled(&pile);
    }

    /// CR 701.20d + CR 616.1: the same arrangement resumed from its parked
    /// carrier. The drain delivers the remaining members one at a time and its
    /// terminal settlement retires B; without it B keeps its lease and its old
    /// occurrence.
    #[test]
    fn drained_placement_settles_a_member_only_the_arrangement_reordered() {
        let mut pile = leased_pile();
        let reorder = LibraryReorderOperation::begin(&pile.state, &[pile.b, pile.a]);
        let logical_zone_change_group = crate::game::triggers::allocate_logical_zone_change_group(
            &mut pile.state,
            &ZoneChangeAnnouncement::all(&[pile.b, pile.a], Zone::Library),
        );
        pile.state.push_batch_delivery(PendingBatchDeliveries {
            component_delivery_parent: None,
            staged: None,
            library_reorder: Some(reorder),
            logical_zone_change_group,
            paused_current: None,
            remaining: vec![pile.b, pile.a],
            destination: Zone::Library,
            source_id: Some(pile.source),
            enter_tapped: EtbTapState::Unspecified,
            exile_tracking: ZoneDeliveryExileTracking::None,
            library_placement: Some(LibraryPosition::Bottom),
            completion: None,
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: vec![pile.b, pile.a],
            zone_change_record_start: 0,
            deferred_events: Vec::new(),
            pre_entry_battlefield: None,
        });

        let mut events = Vec::new();
        drain_pending_batch_deliveries(&mut pile.state, &mut events);

        assert!(pile.state.active_batch_delivery().is_none());
        assert_pile_settled(&pile);
    }
}

#[cfg(test)]
mod armor_admission_tests {
    use super::*;
    use crate::game::scenario::{GameScenario, P0, P1};

    fn parked_armor_board() -> (GameState, [ObjectId; 4]) {
        let mut s = GameScenario::new();
        s.at_phase(crate::types::phase::Phase::PreCombatMain);
        let host = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let aura = s.add_enchantment_from_oracle(P0, "Hyena Umbra",
            "Enchant creature\nEnchanted creature gets +1/+1 and has first strike.\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)")
            .with_subtypes(vec!["Aura"]).id();
        let spider = s.add_enchantment_from_oracle(P0, "Spider Umbra",
            "Enchant creature\nEnchanted creature gets +1/+1 and has reach. (It can block creatures with flying.)\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)")
            .with_subtypes(vec!["Aura"]).id();
        let other = s.add_creature(P1, "Runeclaw Bear", 2, 2).id();
        let day = s
            .add_spell_to_hand_from_oracle(P0, "Day of Judgment", false, "Destroy all creatures.")
            .id();
        let mut runner = s.build();
        crate::game::effects::attach::attach_to(runner.state_mut(), aura, host);
        crate::game::effects::attach::attach_to(runner.state_mut(), spider, host);
        crate::game::layers::flush_layers(runner.state_mut());
        runner.cast(day).resolve();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        (runner.state().clone(), [host, aura, spider, other])
    }

    #[test]
    fn destruction_cache_warmth_does_not_change_state_frames_or_bytes() {
        let (cold, _) = parked_armor_board();
        let mut warm = cold.clone();
        let staged = warm
            .resolution_stack
            .active_batch_delivery_mut()
            .unwrap()
            .staged
            .as_mut()
            .unwrap();
        reconcile_replacement_destruction_population(staged);
        assert!(staged.destruction_member_index.is_some());
        assert_eq!(cold.resolution_stack, warm.resolution_stack);
        assert_eq!(cold, warm);
        assert_eq!(
            serde_json::to_vec(&cold.resolution_stack).unwrap(),
            serde_json::to_vec(&warm.resolution_stack).unwrap()
        );
        let bytes = serde_json::to_string(
            &crate::types::resolution::ResolutionStateWire::from_game_state(warm),
        )
        .unwrap();
        assert!(!bytes.contains("destruction_member_index"));
        let restored =
            serde_json::from_str::<crate::types::resolution::ResolutionStateWire>(&bytes)
                .unwrap()
                .into_game_state();
        assert!(restored
            .active_batch_delivery()
            .unwrap()
            .staged
            .as_ref()
            .unwrap()
            .destruction_member_index
            .is_none());
    }

    /// Supplemental boundary contract for the genuine legacy child path.
    /// Public Wrath/Glimpse tests cover production admission and own holds.
    #[test]
    fn cross_subject_hold_uses_exact_incarnation_and_a_lazy_shared_index() {
        let (state, ids) = parked_armor_board();
        let requests: Vec<_> = ids
            .iter()
            .map(|&id| ZoneMoveRequest::state_based_action(id, Zone::Graveyard))
            .collect();
        let mut owner = state.active_batch_delivery().unwrap().clone();
        owner.staged = Some(new_staged_batch(&state, &requests, Vec::new()));
        let decision = |id: ObjectId| {
            let identity = ObjectIncarnationRef::from_object(&state.objects[&id]);
            let mut pending = state.pending_replacement.as_ref().unwrap().clone();
            pending.proposed =
                ProposedEvent::zone_change(id, Zone::Battlefield, Zone::Graveyard, None);
            pending.delivery_boundary = None;
            HeldReplacementDecision {
                boundary: Some(PendingZoneChangeDelivery::new(
                    identity,
                    pending.proposed.clone(),
                )),
                pending,
                chooser: P0,
                prompt: HeldDecisionPrompt::Replacement,
                drain: None,
            }
        };
        let aura_hold = decision(ids[1]);
        let unrelated = decision(ids[3]);
        owner.staged.as_mut().unwrap().members[1].held_decision = Some(Box::new(aura_hold.clone()));
        owner.staged.as_mut().unwrap().members[3].held_decision = Some(Box::new(unrelated.clone()));
        let (_, own) = replacement::measure_replacement_work(|| {
            withdraw_superseded_hold(&state, &mut owner, 0, &decision(ids[0]))
        });
        assert_eq!(
            [
                own.reconciliation_entries,
                own.reconciliation_member_visits,
                own.destruction_index_builds,
                own.destruction_index_lookups
            ],
            [0; 4]
        );
        assert_eq!(
            owner.staged.as_ref().unwrap().members[1]
                .held_decision
                .as_deref(),
            Some(&aura_hold)
        );
        let (_, cold) = replacement::measure_replacement_work(|| {
            withdraw_superseded_hold(&state, &mut owner, 0, &aura_hold)
        });
        assert_eq!(cold.reconciliation_entries, 1);
        assert_eq!(cold.reconciliation_member_visits, ids.len() as u64);
        assert_eq!(cold.destruction_index_builds, 1);
        assert_eq!(cold.destruction_index_lookups, 1);
        assert!(owner.staged.as_ref().unwrap().members[1]
            .held_decision
            .is_none());
        assert_eq!(
            owner.staged.as_ref().unwrap().members[3]
                .held_decision
                .as_deref(),
            Some(&unrelated)
        );
        owner.staged.as_mut().unwrap().members[1].held_decision = Some(Box::new(aura_hold.clone()));
        let (_, warm) = replacement::measure_replacement_work(|| {
            withdraw_superseded_hold(&state, &mut owner, 0, &aura_hold)
        });
        assert_eq!(
            [
                warm.reconciliation_entries,
                warm.reconciliation_member_visits,
                warm.destruction_index_builds
            ],
            [0; 3]
        );
        assert_eq!(warm.destruction_index_lookups, 1);
        let staged = owner.staged.as_mut().unwrap();
        staged.members[1].identity.incarnation += 1;
        staged.members[1].held_decision = Some(Box::new(aura_hold.clone()));
        staged.destruction_member_index = None;
        withdraw_superseded_hold(&state, &mut owner, 0, &aura_hold);
        assert_eq!(
            owner.staged.as_ref().unwrap().members[1]
                .held_decision
                .as_deref(),
            Some(&aura_hold)
        );
        let mut absent = aura_hold;
        absent.pending.proposed = ProposedEvent::zone_change(
            ObjectId(u64::MAX),
            Zone::Battlefield,
            Zone::Graveyard,
            None,
        );
        withdraw_superseded_hold(&state, &mut owner, 0, &absent);
        assert_eq!(
            owner.staged.as_ref().unwrap().members[3]
                .held_decision
                .as_deref(),
            Some(&unrelated)
        );
    }

    /// Counter control, not a new printed-card behavior claim. Reconsult an
    /// actual held Day of Judgment question through the existing authority.
    #[test]
    fn held_reconsult_counts_the_call_without_armor_population_work() {
        let (mut state, _) = parked_armor_board();
        let mut owner = state
            .resolution_stack
            .take_active_batch_delivery()
            .unwrap()
            .unwrap();
        let index = staged_asking_index(&owner).unwrap();
        let decision = HeldReplacementDecision {
            pending: state.pending_replacement.take().unwrap(),
            chooser: P0,
            prompt: HeldDecisionPrompt::Replacement,
            boundary: owner.paused_current.take(),
            drain: None,
        };
        let staged = owner.staged.as_mut().unwrap();
        staged.asking = None;
        staged.members[index].held_decision = Some(Box::new(decision));
        state.waiting_for = WaitingFor::Priority { player: P0 };
        let mut events = Vec::new();
        let (_, work) = replacement::measure_replacement_work(|| {
            reconsult_held_decision(&mut state, &mut owner, index, &mut events)
        });
        assert_eq!(work.staged_held_reconsults, 1);
        assert_eq!(
            [
                work.armor_admission_entries,
                work.reconciliation_entries,
                work.reconciliation_member_visits,
                work.destruction_index_builds,
                work.destruction_index_lookups
            ],
            [0; 5]
        );
        assert!(owner.staged.as_ref().unwrap().members[index]
            .held_decision
            .is_some());
    }
}
