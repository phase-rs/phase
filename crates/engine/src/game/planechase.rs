//! CR 901: Planechase — the planar deck, planeswalking, the planar die, and
//! chaos resolution.
//!
//! Planes (CR 311) and phenomena (CR 312) are nontraditional cards that remain
//! in the command zone throughout the game (CR 311.2 / CR 312.2). In the
//! single-planar-deck option (CR 901.15) the engine tracks one shared deck in
//! [`GameState::planar_deck`]; the single active face-up card lives in
//! [`GameState::command_zone`], while the rest of the deck (face down) is held
//! in `planar_deck` (front = top).
//!
//! This module is the runtime score-lever: it owns planeswalking
//! ([`planeswalk`], [`resolve_planeswalk_via_replacements`]), the planar die
//! ([`roll_planar_die`]), chaos resolution ([`chaos_ensues`]), the phenomenon
//! encounter entry point ([`encounter`]), and the phenomenon-leaves-stack
//! state-based planeswalk ([`check_phenomenon_planeswalk_sba`]).
//!
//! Trigger collection is NOT performed here. Like every other event-emitting
//! subsystem (e.g. dungeon completion in `sba::check_dungeon_completion`), these
//! functions push `GameEvent`s into the caller's event buffer; the engine loop
//! then turns those events into triggers via `collect_triggers_into_deferred`.
//! Plane/phenomenon triggers are scanned from the command zone because
//! `synthesize_planechase` stamps `trigger_zones = [Zone::Command]` onto them
//! (CR 113.6b), which makes `trigger_opts_in_to_command_zone` admit them.

use crate::types::game_state::RandomDraw;
use std::collections::HashSet;

use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::game::engine::{EngineError, PriorityPrincipal};
use crate::game::game_object::GameObject;
use crate::game::turn_control;
use crate::types::card_type::CoreType;
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, ManaAbilityResume, StackEntryKind, WaitingFor};
use crate::types::identifiers::ObjectId;
use crate::types::mana::ManaCost;
use crate::types::player::PlayerId;
use crate::types::proposed_event::AppliedReplacementKey;
use crate::types::zones::Zone;

pub use crate::types::proposed_event::PlaneswalkCause;

/// An engine-authored planar-die special-action announcement for Priority
/// preflight. The private field prevents sibling modules from manufacturing a
/// unit-like announcement without the Planechase legality authority.
pub(in crate::game) struct PriorityPlanarDieAnnouncement {
    _private: (),
}

impl PriorityPlanarDieAnnouncement {
    fn new() -> Self {
        Self { _private: () }
    }
}

/// CR 901.9d / CR 706.7: The face the planar die landed on. The planar die is
/// symbolic (CR 901.3a: one Planeswalker face, one chaos face, four blank
/// faces) rather than numeric, so the engine models the outcome as the symbol,
/// not a 1-6 number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlanarDieFace {
    /// CR 901.3a: the Planeswalker symbol — the roller may planeswalk.
    Planeswalk,
    /// CR 901.3a / CR 901.9b: the chaos symbol — chaos ensues.
    Chaos,
    /// CR 901.3a: one of the four blank faces — nothing happens.
    Blank,
}

/// CR 311.2 / CR 312.2: The active plane/phenomenon is the command-zone object
/// whose core type is Plane or Phenomenon. Returns its `ObjectId`, or `None`
/// outside a Planechase game.
pub fn active_plane(state: &GameState) -> Option<ObjectId> {
    state
        .command_zone
        .iter()
        .copied()
        .find(|id| is_planar_object(state, *id))
}

/// CR 311 / CR 312: True when the object is a plane or phenomenon.
fn is_planar_object(state: &GameState, id: ObjectId) -> bool {
    state.objects.get(&id).is_some_and(|o| {
        o.card_types
            .core_types
            .iter()
            .any(|ct| matches!(ct, CoreType::Plane | CoreType::Phenomenon))
    })
}

/// CR 801.18: True when `source_id` is exempt from limited range of influence
/// — either a plane/phenomenon card (CR 311 / CR 312) or the synthetic
/// planeswalking-ability sentinel (CR 901.8, [`is_planar_ability_source`]).
/// Note: Grand Melee is not a configured format in this engine yet; if added,
/// exclude it here.
pub fn is_range_exempt_planar_source(state: &GameState, source_id: ObjectId) -> bool {
    is_planar_object(state, source_id) || is_planar_ability_source(source_id)
}

/// CR 901.15b / CR 901.6 / CR 311.5 / CR 312.4: In a single communal planar
/// deck game, the planar controller is considered the owner of all cards in
/// the planar deck, and controls each face-up plane/phenomenon.
pub fn restamp_planar_objects_to_controller(state: &mut GameState) {
    let Some(controller) = state.planar_controller else {
        return;
    };
    let mut ids: Vec<ObjectId> = state.planar_deck.iter().copied().collect();
    ids.extend(
        state
            .command_zone
            .iter()
            .copied()
            .filter(|id| is_planar_object(state, *id)),
    );
    ids.sort_by_key(|id| id.0);
    ids.dedup();
    for id in ids {
        if let Some(obj) = state.objects.get_mut(&id) {
            obj.owner = controller;
            obj.controller = controller;
        }
    }
}

fn restamp_planar_deck_to_controller(state: &mut GameState, controller: PlayerId) {
    for id in state.planar_deck.iter().copied().collect::<Vec<_>>() {
        if let Some(obj) = state.objects.get_mut(&id) {
            obj.owner = controller;
            obj.controller = controller;
        }
    }
}

/// CR 312: True when the active card in the command zone is a phenomenon.
fn active_is_phenomenon(state: &GameState) -> bool {
    active_plane(state).is_some_and(|id| {
        state
            .objects
            .get(&id)
            .is_some_and(|o| o.card_types.core_types.contains(&CoreType::Phenomenon))
    })
}

/// CR 901.9 / CR 901.3a: Roll the planar die and resolve its outcome.
///
/// The planar die has six faces: one Planeswalker symbol, one chaos symbol, and
/// four blank faces (CR 901.3a) — a 1/1/4 distribution. We roll a d6 and map
/// `1 -> Planeswalk`, `2 -> Chaos`, `3..=6 -> Blank`. A `PlanarDieRolled` event
/// records the symbolic outcome so any "whenever a player rolls the planar die"
/// abilities can match on it.
///
/// CR 901.9c / CR 901.8: the Planeswalker symbol triggers the synthetic
/// "planeswalking ability," which is put on the stack and resolves at the next
/// priority (NOT inline) via `dispatch_synthetic_trigger`. The chaos symbol
/// (CR 901.9b) and blank faces (CR 901.9c) are resolved on the spot.
///
/// CR 901.9d / CR 706.7: rolling the planar die DOES cause any ability that
/// triggers "whenever a player rolls one or more dice" (`TriggerMode::RolledDie`,
/// matched on `GameEvent::DieRolled`) to trigger — so a sides-less, result-less
/// `DieRolled { sides: 6, result: None }` is emitted. Only effects that refer to
/// a *numerical result* of the roll ignore the planar die, because it is symbolic
/// (CR 901.3a) and has no numeric face value; those consumers guard on `None`.
pub fn roll_planar_die(
    state: &mut GameState,
    player_id: PlayerId,
    events: &mut Vec<GameEvent>,
) -> PlanarDieFace {
    // CR 901.3a: 4 blank / 1 Planeswalker / 1 chaos.
    let face = match state.rng.draw(RandomDraw::Outcome).random_range(1..=6) {
        1 => PlanarDieFace::Planeswalk,
        2 => PlanarDieFace::Chaos,
        _ => PlanarDieFace::Blank,
    };
    events.push(GameEvent::PlanarDieRolled { player_id, face });
    // CR 901.9d / CR 706.7: rolling the planar die also fires generic "whenever a
    // player rolls one or more dice" triggers (`TriggerMode::RolledDie`, keyed on
    // `GameEvent::DieRolled`). The planar die is symbolic (CR 901.3a) with no
    // numeric face, so we emit `DieRolled { result: None }`: the `RolledDie`
    // matcher fires on it, while every numeric-result consumer (CR 706.7) guards
    // on `None` and ignores the planar roll. `sides: 6` reflects the six-faced
    // planar die (CR 901.3a) so `die_sides: Some(6)` triggers match (CR 706.7).
    events.push(GameEvent::DieRolled {
        player_id,
        sides: 6,
        result: None,
        pre_entry_source: None,
    });
    match face {
        // CR 901.9a / CR 901.9c: the Planeswalker symbol triggers the synthetic
        // "planeswalking ability" (CR 901.8), which is put on the stack and
        // resolves at the next priority — NOT inline. We dispatch it as a
        // synthetic trigger so it reaches the stack like any other triggered
        // ability (mirrors dungeon room triggers).
        PlanarDieFace::Planeswalk => queue_planeswalk_trigger(state, player_id, events),
        // CR 901.9b: the chaos symbol makes chaos ensue.
        PlanarDieFace::Chaos => chaos_ensues(state, events),
        // CR 901.9c: a blank face does nothing.
        PlanarDieFace::Blank => {}
    }
    face
}

/// CR 901.8 / CR 901.9c: queue the synthetic "planeswalking ability" so it is
/// put on the stack and resolves at the next priority (NOT inline). The ability
/// has no source (CR 901.8), so it uses a synthetic sentinel source id, and is
/// controlled by the roller (CR 901.8). Mirrors
/// `effects::venture::queue_room_trigger`.
fn queue_planeswalk_trigger(
    state: &mut GameState,
    player_id: PlayerId,
    events: &mut Vec<GameEvent>,
) {
    let source_id = planar_ability_sentinel_id(player_id);
    let pending = crate::game::triggers::PendingTrigger {
        source_id,
        // CR 901.8: controlled by the player whose roll caused the trigger.
        controller: player_id,
        condition: None,
        ability: Box::new(crate::types::ability::ResolvedAbility::new(
            crate::types::ability::Effect::Planeswalk,
            vec![],
            source_id,
            player_id,
        )),
        timestamp: 0,
        target_constraints: vec![],
        distribute: None,
        // CR 901.8: a parameterless ability with no event-context resolution.
        trigger_event: None,
        modal: None,
        mode_abilities: vec![],
        description: Some("Planeswalking ability".into()),
        may_trigger_origin: None,
        subject_match_count: None,
        damage_total: None,
        die_result: None,
        provenance: None,
    };
    crate::game::triggers::dispatch_synthetic_trigger(state, pending, events);
}

/// CR 701.31b / CR 901.11: To planeswalk is to put each face-up plane/phenomenon
/// card on the bottom of its owner's planar deck face down, then move the top
/// card of the planar deck off it and turn it face up.
///
/// In the single-deck option (CR 901.15) the active card lives in the command
/// zone and the rest of the deck (face down) is held in `planar_deck` (front =
/// top). This rotates the active card to the bottom of `planar_deck` face down
/// and promotes the previous top into the command zone face up, then emits a
/// `Planeswalked { from, to }` event (CR 701.31d: `from` = the card turned face
/// down, `to` = the card turned face up).
///
/// CR 701.31b edge case — only the active card exists: if the planar deck is
/// empty, putting the departing card on the bottom makes it the sole card, so
/// moving the top card off and turning it face up turns the *same* card face up
/// again. The net effect is that the active plane stays active (a self-
/// planeswalk: `from == to`); the command zone is never left empty.
///
/// Trigger collection (CR 603.3): the `Planeswalked` event triggers both the
/// departing plane's "planeswalk away from ~" ability
/// (`Planeswalked { role: From }`) and the arriving plane's
/// "planeswalk to / encounter ~" ability (`Planeswalked { role: To }`). Both
/// abilities function from the command zone
/// (`trigger_zones = [Command]`, stamped by `synthesize_planechase`), and the
/// command-zone trigger scan only inspects objects currently in
/// `state.command_zone`. Because planeswalking removes the departing card from
/// the command zone, its leave-the-zone trigger must be collected *while it is
/// still present*. We therefore promote the arriving card, keep both endpoints
/// momentarily in the command zone, collect triggers into `deferred_triggers`
/// (CR 603.3: they reach the stack at the next priority, not immediately), then
/// finish moving the departing card out. This mirrors the deferred-trigger
/// contract used elsewhere (`engine_priority`/`engine_resolution_choices`).
pub fn planeswalk(state: &mut GameState, player_id: PlayerId, events: &mut Vec<GameEvent>) {
    let from = active_plane(state);

    // CR 701.31b: turn the departing card face down, but leave it in the command
    // zone for now so its leave-the-zone trigger can still be scanned.
    if let Some(from_id) = from {
        if let Some(obj) = state.objects.get_mut(&from_id) {
            obj.face_down = true;
        }
    }

    // CR 701.31b: move the top card of the planar deck off it and turn it face up
    // in the command zone. When the deck is empty, the departing card would be
    // the bottom-most (and only) card after rotation, hence also the new top —
    // so it turns face up again and stays active rather than emptying the zone.
    let to = state.planar_deck.pop_front().or(from);
    if let Some(to_id) = to {
        // CR 311.5 / CR 312.4: the controller of a face-up plane/phenomenon is
        // the planar controller. Stamp it onto the newly promoted card so its
        // "you"-scoped triggers resolve for the right player. Fall back to the
        // walking player before the planar controller is established.
        let new_controller = state.planar_controller.unwrap_or(player_id);
        if let Some(obj) = state.objects.get_mut(&to_id) {
            obj.face_down = false;
            obj.controller = new_controller;
            obj.owner = new_controller;
        }
        // CR 701.31b self-planeswalk: when `to == from` the card never left the
        // command zone, so don't push a duplicate entry.
        if !state.command_zone.contains(&to_id) {
            // allow-raw-zone: planar-deck rotation stays in command zone (CR 901.4 + CR 701.31b).
            state.command_zone.push_back(to_id);
        }
    }

    // CR 701.31d / CR 901.11: announce the planeswalk endpoints.
    let planeswalk_event = GameEvent::Planeswalked {
        player_id,
        from,
        to,
    };
    events.push(planeswalk_event.clone());

    // CR 603.3: collect both endpoints' triggers while the departing card is
    // still in the command zone; they are deferred to the next priority.
    crate::game::triggers::collect_triggers_into_deferred(state, &[planeswalk_event]);
    // CR 603.2c: the next ordinary scan must skip this already-collected movement.
    let planeswalked = events.len() - 1;
    crate::game::triggers::claim_events_for_ordinary_collection(state, events, planeswalked);

    // CR 701.31b: now finish moving the departing card to the bottom of the
    // planar deck, removing it from the command zone (face down). In the
    // self-planeswalk case (`to == from`, empty deck) the departing card is the
    // card that turned face up again, so it must stay in the command zone face
    // up — skip the rotation entirely.
    if let Some(from_id) = from {
        if to != Some(from_id) {
            // allow-raw-zone: planar-deck rotation stays in command zone (CR 901.4 + CR 701.31b).
            state.command_zone.retain(|&id| id != from_id);
            state.planar_deck.push_back(from_id);
        }
    }
    restamp_planar_objects_to_controller(state);
}

/// CR 901.5 / CR 103.7: Reveal the starting plane after opening-hand actions.
/// Phenomena are rotated to the bottom until a Plane is revealed. No
/// Planeswalked/Chaos/DieRolled events are emitted and no triggers are
/// collected for this starting reveal.
pub fn reveal_starting_plane(state: &mut GameState) {
    if !state.format_config.format.is_planechase_family()
        || active_plane(state).is_some()
        || state.planar_deck.is_empty()
    {
        return;
    }
    state.planar_controller = Some(state.active_player);
    let mut remaining = state.planar_deck.len();
    while remaining > 0 {
        remaining -= 1;
        let Some(id) = state.planar_deck.pop_front() else {
            return;
        };
        let Some(obj) = state.objects.get_mut(&id) else {
            continue;
        };
        if obj.card_types.core_types.contains(&CoreType::Plane) {
            obj.face_down = false;
            // allow-raw-zone: starting-plane reveal stays in command zone (CR 901.4 + CR 901.5).
            obj.zone = Zone::Command;
            // allow-raw-zone: starting-plane reveal stays in command zone (CR 901.4 + CR 901.5).
            state.command_zone.push_back(id);
            restamp_planar_objects_to_controller(state);
            return;
        }
        obj.face_down = true;
        state.planar_deck.push_back(id);
    }
    restamp_planar_objects_to_controller(state);
}

pub fn planar_die_action_count_this_turn(state: &GameState, player: PlayerId) -> u32 {
    state
        .planar_die_actions_this_turn
        .get(&player)
        .copied()
        .unwrap_or(0)
}

/// CR 901.9 / CR 116.2i: The Nth planar die special action in a turn costs
/// generic mana equal to the number of previous such actions that turn.
pub fn planar_die_roll_cost(state: &GameState, player: PlayerId) -> ManaCost {
    ManaCost::generic(planar_die_action_count_this_turn(state, player))
}

/// CR 901.9 / CR 116.2i: Active player may roll during a main phase while they
/// have priority and the stack is empty, if they can pay the escalating cost.
pub fn can_roll_planar_die(state: &GameState, player: PlayerId) -> bool {
    if !state.format_config.format.is_planechase_family()
        || state.active_player != player
        || !matches!(state.waiting_for, WaitingFor::Priority { .. })
        || turn_control::priority_seat(state) != player
        || !matches!(
            state.phase,
            crate::types::phase::Phase::PreCombatMain | crate::types::phase::Phase::PostCombatMain
        )
        || !state.stack.is_empty()
        || !crate::game::players::is_alive(state, player)
        || state.planar_controller.is_none()
        || (active_plane(state).is_none() && state.planar_deck.is_empty())
    {
        return false;
    }
    let cost = planar_die_roll_cost(state, player);
    if cost.is_without_paying_mana() {
        return true;
    }
    // CR 116.2i + CR 605.3b + CR 605.4a + CR 608.2d: the live payment carries
    // a `ManaAbilityResume::PlanarDieRoll` root, so it can suspend for a
    // replacement-aware cost move or a pre-spend echo choice and finish the
    // locked-cost roll afterwards. The preview may therefore count that bonus.
    crate::game::casting::can_pay_special_action_mana_cost_after_auto_tap(
        state,
        player,
        None,
        &cost,
        crate::types::mana::SpecialAction::RollPlanarDie,
        crate::game::casting::PausedManaPayment::Resumable,
    )
}

/// Returns the finite planar-die special action for the current Priority holder
/// when the existing Planechase legality and payment authority admits it.
pub(in crate::game) fn priority_planar_die_announcement(
    state: &GameState,
    principal: &PriorityPrincipal,
) -> Option<PriorityPlanarDieAnnouncement> {
    can_roll_planar_die(state, principal.semantic_holder()).then(PriorityPlanarDieAnnouncement::new)
}

/// CR 116.2i + CR 605.3b + CR 616.1: Outcome of the paid planar-die special
/// action. `Paused` means a mana source's own cost (or a pre-spend echo choice)
/// suspended the payment; the typed `ManaAbilityResume::PlanarDieRoll` root
/// finishes the roll once that continuation settles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaidPlanarDieAction {
    Rolled(PlanarDieFace),
    Paused,
}

pub fn take_paid_planar_die_action(
    state: &mut GameState,
    player: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<PaidPlanarDieAction, EngineError> {
    if !can_roll_planar_die(state, player) {
        return Err(EngineError::ActionNotAllowed(
            "Cannot roll the planar die now".to_string(),
        ));
    }
    // CR 116.2i: lock the escalating cost at announcement; the resume must not
    // recompute it after the action counter changes.
    let cost = planar_die_roll_cost(state, player);
    let resume = ManaAbilityResume::PlanarDieRoll {
        player,
        cost: cost.clone(),
    };
    resume_planar_die_payment(state, player, &cost, &resume, events)
}

/// CR 116.2i + CR 605.3b + CR 616.1: Retry or finish the locked-cost planar-die
/// payment under its typed special-action root. The roll commits exactly once,
/// after every paused cost move and pre-spend echo choice has settled.
pub(crate) fn resume_paid_planar_die_roll(
    state: &mut GameState,
    player: PlayerId,
    cost: ManaCost,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let resume = ManaAbilityResume::PlanarDieRoll {
        player,
        cost: cost.clone(),
    };
    match resume_planar_die_payment(state, player, &cost, &resume, events)? {
        PaidPlanarDieAction::Rolled(_) => Ok(WaitingFor::Priority { player }),
        PaidPlanarDieAction::Paused => Ok(state.waiting_for.clone()),
    }
}

fn resume_planar_die_payment(
    state: &mut GameState,
    player: PlayerId,
    cost: &ManaCost,
    resume: &ManaAbilityResume,
    events: &mut Vec<GameEvent>,
) -> Result<PaidPlanarDieAction, EngineError> {
    match crate::game::casting::pay_special_action_mana_cost_with_resume(
        state,
        player,
        None,
        cost,
        crate::types::mana::SpecialAction::RollPlanarDie,
        Some(resume),
        events,
    )? {
        crate::game::casting::SpecialActionManaPayment::Paid => Ok(PaidPlanarDieAction::Rolled(
            finish_paid_planar_die_roll(state, player, events),
        )),
        crate::game::casting::SpecialActionManaPayment::Paused => Ok(PaidPlanarDieAction::Paused),
    }
}

/// CR 116.2i + CR 901.9: Commit the paid roll once: increment the per-turn
/// action count, then roll. Emits the roll events into the caller's buffer so
/// the ordinary post-action pipeline collects "whenever you roll" triggers.
pub(crate) fn finish_paid_planar_die_roll(
    state: &mut GameState,
    player: PlayerId,
    events: &mut Vec<GameEvent>,
) -> PlanarDieFace {
    *state
        .planar_die_actions_this_turn
        .entry(player)
        .or_insert(0) += 1;
    roll_planar_die(state, player, events)
}

/// CR 311.7 / CR 901.9b: Chaos ensues — the active plane's chaos-triggered
/// ability triggers. Emits a `ChaosEnsued` event keyed by the active plane so
/// its "whenever chaos ensues" trigger (and only its own) matches.
pub fn chaos_ensues(state: &mut GameState, events: &mut Vec<GameEvent>) {
    if let Some(plane_id) = active_plane(state) {
        events.push(GameEvent::ChaosEnsued { plane_id });
    }
}

/// CR 312.5: "When you encounter [this phenomenon]" means "When you move this
/// card off a planar deck and turn it face up." Encountering a phenomenon is the
/// planeswalk that turns it face up; this entry point routes that planeswalk
/// through the replacement pipeline (CR 614.1a), then emits the `Planeswalked
/// { to }` event the encounter trigger matches on completion.
pub fn encounter(state: &mut GameState, player_id: PlayerId, events: &mut Vec<GameEvent>) {
    let _ = resolve_planeswalk_via_replacements(
        state,
        player_id,
        PlaneswalkCause::RulesProcess,
        HashSet::new(),
        events,
    );
}

/// CR 704.6f / CR 312.7: If a phenomenon card is face up in the command zone and
/// it isn't the source of a triggered ability that has triggered but not yet
/// left the stack, its controller planeswalks. This is a state-based action.
///
/// Returns [`Some(PlaneswalkResolution::Deferred)`] when a replacement pauses
/// mid-planeswalk (Susan Foreman arrange); the SBA fixpoint loop must yield until
/// the pause resolves.
pub fn check_phenomenon_planeswalk_sba(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    waiting: &[crate::game::triggers::PendingTriggerContext],
) -> Option<PlaneswalkResolution> {
    let controller = state.planar_controller?;
    if !active_is_phenomenon(state) {
        return None;
    }
    let phenomenon_id = active_plane(state)?;
    // CR 704.6f: do not planeswalk while a triggered ability of the phenomenon
    // has triggered but not yet left the stack.
    if crate::game::sba::is_source_of_ability_not_yet_left_stack(state, waiting, phenomenon_id) {
        return None;
    }
    let resolution = resolve_planeswalk_via_replacements(
        state,
        controller,
        PlaneswalkCause::RulesProcess,
        HashSet::new(),
        events,
    );
    match resolution {
        PlaneswalkResolution::Completed => {
            *any_performed = true;
        }
        PlaneswalkResolution::Deferred => {}
    }
    Some(resolution)
}

/// Sentinel base for the synthetic source ObjectId of the CR 901.8
/// "planeswalking ability." Each player gets
/// `PLANAR_ABILITY_SENTINEL_BASE + player.0 as u64`.
///
/// CR 901.8: the planeswalking ability "has no source," so it cannot reuse a
/// real object id. We pick a distinct high-byte namespace from the dungeon
/// room-trigger sentinel (`dungeon::DUNGEON_SENTINEL_BASE` = `0xD0_..`) so the
/// two synthetic-source spaces never collide. Synthetic sources that are not
/// present in `state.objects` are supported by the trigger pipeline
/// (`triggers.rs` synthetic-source handling).
pub const PLANAR_ABILITY_SENTINEL_BASE: u64 = 0xD1_0000_0000;

/// CR 901.8: the synthetic ObjectId for a player's planeswalking ability,
/// controlled by the player whose planar die roll caused it to trigger.
pub fn planar_ability_sentinel_id(player: PlayerId) -> ObjectId {
    ObjectId(PLANAR_ABILITY_SENTINEL_BASE + player.0 as u64)
}

/// CR 901.8: width of one synthetic-source high-byte namespace block. Dungeon
/// sentinels occupy `0xD0_..` (`dungeon::DUNGEON_SENTINEL_BASE`), planar-ability
/// sentinels `0xD1_..` (`PLANAR_ABILITY_SENTINEL_BASE`); each block is
/// `0x1_0000_0000` wide and player ids are tiny (`player.0 < BLOCK` in every
/// real game), so a `[base, base + BLOCK)` range check is exact and
/// collision-free with the adjacent dungeon (`0xD0_..`) and next (`0xD2_..`)
/// namespace blocks.
const PLANAR_ABILITY_SENTINEL_BLOCK: u64 = 0x1_0000_0000;

/// Outcome of routing a planeswalk through the replacement pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaneswalkResolution {
    /// The planeswalk completed (zone rotation and/or inline substitute drain).
    Completed,
    /// Replacement paused for player input (Susan arrange, CR 616 choice).
    Deferred,
}

/// CR 701.31 + CR 614.1a: Single authority for every replaceable planeswalk.
/// Performs zone rotation on `Execute`, drains substitutes on `Prevented`, and
/// parks CR 616 choices on `NeedsChoice`.
pub fn resolve_planeswalk_via_replacements(
    state: &mut GameState,
    player_id: PlayerId,
    cause: PlaneswalkCause,
    applied: HashSet<AppliedReplacementKey>,
    events: &mut Vec<GameEvent>,
) -> PlaneswalkResolution {
    use crate::game::replacement::{self, ReplacementResult};

    match planeswalk_through_replacements(state, player_id, cause, applied, events) {
        ReplacementResult::Execute(_) => PlaneswalkResolution::Completed,
        ReplacementResult::Prevented => {
            if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                PlaneswalkResolution::Completed
            } else {
                PlaneswalkResolution::Deferred
            }
        }
        ReplacementResult::NeedsChoice(player) => {
            state.set_waiting_for(replacement::replacement_choice_waiting_for(player, state));
            PlaneswalkResolution::Deferred
        }
    }
}

/// CR 701.31 + CR 614.1a: Route a planeswalk through the replacement pipeline.
/// On `Execute`, performs the zone rotation. On `Prevented`, drains any stashed
/// substitute exactly once (Fixed Point chaos ensues, Susan Foreman arrange chain).
pub fn planeswalk_through_replacements(
    state: &mut GameState,
    player_id: PlayerId,
    cause: PlaneswalkCause,
    applied: HashSet<AppliedReplacementKey>,
    events: &mut Vec<GameEvent>,
) -> crate::game::replacement::ReplacementResult {
    use crate::game::replacement::{self, ReplacementResult};
    use crate::types::proposed_event::ProposedEvent;

    let proposed = ProposedEvent::planeswalk_with_applied(player_id, cause, applied);
    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(ProposedEvent::Planeswalk { player_id, .. }) => {
            planeswalk(state, player_id, events);
            ReplacementResult::Execute(ProposedEvent::planeswalk_with_applied(
                player_id,
                cause,
                HashSet::new(),
            ))
        }
        ReplacementResult::Execute(other) => ReplacementResult::Execute(other),
        ReplacementResult::Prevented => {
            if state.has_post_replacement_drain() {
                let _ = crate::game::engine_replacement::apply_pending_post_replacement_effect(
                    state, None, None, None, events,
                );
            }
            ReplacementResult::Prevented
        }
        ReplacementResult::NeedsChoice(player) => ReplacementResult::NeedsChoice(player),
    }
}

/// CR 901.8 / CR 901.9c: true when `id` is a synthetic planeswalking-ability
/// sentinel (`PLANAR_ABILITY_SENTINEL_BASE + player.0`). Used to tag planar-die
/// `Effect::Planeswalk` resolutions with [`PlaneswalkCause::PlanarDie`].
pub fn is_planar_ability_source(id: ObjectId) -> bool {
    id.0 >= PLANAR_ABILITY_SENTINEL_BASE
        && id.0 < PLANAR_ABILITY_SENTINEL_BASE + PLANAR_ABILITY_SENTINEL_BLOCK
}

/// CR 311.5 / CR 312.4 / CR 901.6: Designate `new` as the planar controller and
/// sync the active face-up plane/phenomenon's `.controller` to match. The
/// controller of a face-up plane or phenomenon is, by rule, the planar
/// controller — keeping the object's `.controller` in lockstep means its
/// "you"-scoped abilities resolve for the correct player.
///
/// No-op outside a Planechase game (no planar controller, empty planar deck, and
/// no active plane), so non-Planechase turn/elimination paths can call this
/// unconditionally without side effects.
pub fn set_planar_controller(state: &mut GameState, new: PlayerId, _events: &mut Vec<GameEvent>) {
    if state.planar_controller.is_none()
        && state.planar_deck.is_empty()
        && active_plane(state).is_none()
    {
        return;
    }
    state.planar_controller = Some(new);
    restamp_planar_objects_to_controller(state);
}

#[derive(Debug, Clone, Copy)]
pub struct PlanarHandoff {
    new_controller: Option<PlayerId>,
    active: Option<ObjectId>,
}

pub fn prepare_player_left_game_handoff(
    state: &mut GameState,
    leaving: PlayerId,
    leaving_set: &HashSet<PlayerId>,
) -> Option<PlanarHandoff> {
    if !state.format_config.format.is_planechase_family()
        || state.planar_controller != Some(leaving)
    {
        return None;
    }
    let active = active_plane(state).filter(|id| {
        state
            .objects
            .get(id)
            .is_some_and(|obj| obj.owner == leaving || obj.controller == leaving)
    });
    let new_controller = state
        .seat_order
        .iter()
        .copied()
        .cycle()
        .skip_while(|pid| *pid != leaving)
        .skip(1)
        .take(state.seat_order.len().saturating_sub(1))
        .find(|pid| crate::game::players::is_alive(state, *pid) && !leaving_set.contains(pid));
    state.planar_controller = new_controller;
    if let Some(new_controller) = new_controller {
        restamp_planar_deck_to_controller(state, new_controller);
    }
    Some(PlanarHandoff {
        new_controller,
        active,
    })
}

pub fn preserve_phenomenon_stack_abilities_for_handoff(
    state: &mut GameState,
    handoff: Option<PlanarHandoff>,
) {
    let Some(handoff) = handoff else {
        return;
    };
    let (Some(active), Some(new_controller)) = (handoff.active, handoff.new_controller) else {
        return;
    };
    let is_phenomenon = state
        .objects
        .get(&active)
        .is_some_and(|obj| obj.card_types.core_types.contains(&CoreType::Phenomenon));
    if !is_phenomenon {
        return;
    }
    // CR 901.10b: phenomenon abilities owned by a player who left remain on
    // the stack controlled by the new planar controller.
    let handed_off: Vec<_> = state
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == active
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .map(|entry| entry.id)
        .collect();
    for entry_id in handed_off {
        super::stack::edit_stack_entry(state, entry_id, |entry| {
            entry.controller = new_controller;
        });
    }
}

pub fn finish_player_left_game_handoff(
    state: &mut GameState,
    handoff: Option<PlanarHandoff>,
    events: &mut Vec<GameEvent>,
) {
    let Some(handoff) = handoff else {
        return;
    };
    let Some(new_controller) = handoff.new_controller else {
        state.planar_controller = None;
        return;
    };
    if let Some(active) = handoff.active {
        if state.command_zone.contains(&active) {
            let req =
                crate::game::zone_pipeline::ZoneMoveRequest::player_left_game(active, Zone::Exile);
            crate::game::zone_pipeline::move_object(state, req, events);
        }
    }
    let active_left = handoff
        .active
        .is_some_and(|id| !state.command_zone.contains(&id));
    if !active_left {
        set_planar_controller(state, new_controller, events);
        return;
    }
    // CR 901.10a: if a plane leaves while a planeswalking ability is on the
    // stack, that ability ceases to exist.
    state
        .stack
        .retain(|entry| entry.source_id.0 < PLANAR_ABILITY_SENTINEL_BASE);

    let Some(to_id) = state.planar_deck.pop_front() else {
        restamp_planar_objects_to_controller(state);
        return;
    };
    if let Some(obj) = state.objects.get_mut(&to_id) {
        obj.face_down = false;
        // allow-raw-zone: player-left planar promotion stays in command zone (CR 901.4 + CR 901.10).
        obj.zone = Zone::Command;
        obj.owner = new_controller;
        obj.controller = new_controller;
    }
    // allow-raw-zone: player-left planar promotion stays in command zone (CR 901.4 + CR 901.10).
    state.command_zone.push_back(to_id);
    restamp_planar_objects_to_controller(state);
    let event = GameEvent::Planeswalked {
        player_id: new_controller,
        from: handoff.active,
        to: Some(to_id),
    };
    events.push(event.clone());
    // CR 901.11: player-left-game handoff after the starting plane is a real
    // planeswalk, so collect normal planeswalk/encounter triggers.
    crate::game::triggers::collect_triggers_into_deferred(state, &[event]);
    // CR 603.2c: claim the occurrence for the ordinary collectors, so a scan of
    // the departure's events doesn't collect its triggers a second time.
    let planeswalked = events.len() - 1;
    crate::game::triggers::claim_events_for_ordinary_collection(state, events, planeswalked);
}

/// CR 311.5: helper so callers can confirm an object is a plane/phenomenon
/// without importing `CoreType` (used by tests and future deck loading).
pub fn object_is_planar(obj: &GameObject) -> bool {
    obj.card_types
        .core_types
        .iter()
        .any(|ct| matches!(ct, CoreType::Plane | CoreType::Phenomenon))
}
