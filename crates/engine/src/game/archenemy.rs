//! CR 904: Archenemy — the scheme deck, setting schemes in motion, and the
//! abandon state-based action.
//!
//! Schemes (CR 314) are nontraditional cards that remain in the command zone
//! throughout the game (CR 314.2), both while face down in the scheme deck and
//! while face up after being set in motion. They are not permanents and can't
//! be cast (CR 314.2).
//!
//! In the single-scheme-deck Archenemy option (CR 904.3 / CR 904.4) the engine
//! tracks one deck in [`GameState::scheme_deck`] (front = top, face down).
//! Schemes that are set in motion (CR 904.9) turn face up and live in
//! [`GameState::command_zone`]; non-ongoing schemes are turned face down and put
//! on the bottom of the scheme deck by a state-based action (CR 904.10 /
//! CR 314.6), while ongoing schemes (CR 904.11) stay face up until an ability
//! abandons them.
//!
//! This is the runtime sibling of `game::planechase`: it owns setting a scheme
//! in motion ([`set_in_motion`]), abandoning a scheme ([`abandon`]), and the
//! non-ongoing-scheme state-based action ([`check_scheme_abandon_sba`]).
//!
//! Trigger collection: scheme triggers function from the command zone because
//! `synthesize_archenemy` stamps `trigger_zones = [Zone::Command]` onto them
//! (CR 113.6b / CR 314.4 / CR 904.8). The set-in-motion and abandon
//! turn-based/state-based actions don't use the stack (CR 904.9 / CR 904.10),
//! but the resulting triggered abilities are collected the next time a player
//! would receive priority (CR 603.2 / CR 603.3). The two actions collect their
//! triggers via DIFFERENT mechanisms, and this asymmetry is deliberate:
//!
//! - [`set_in_motion`] does NOT self-collect. Its only caller, `finish_enter_phase`, runs as
//!   the archenemy's precombat main phase begins (CR 904.9). The precombat-main arm of
//!   `turns::auto_advance_once` then holds the triggers of every event after that phase's
//!   entry event (`turns::hold_turn_based_action_triggers`), which claims the
//!   `SchemeSetInMotion` occurrence for ordinary collection (CR 603.2c), so the post-action
//!   scan does not collect it again. It goes on the stack with the phase's other first-main
//!   triggers in one batch (CR 703.4e + CR 117.3a + CR 603.3b). Its "as you set this scheme in motion"
//!   choices are made by that arm right after the hold, before the lore counters (CR 703.4f), through
//!   [`resolve_pending_as_set_in_motion_choices`].
//! - [`abandon`] DOES self-collect (single authority), because an abandon effect
//!   turns a face-up ongoing scheme face down and removes it from the command
//!   zone. It collects the `SchemeAbandoned` trigger while the scheme is still
//!   face up in the command zone (CR 314.4 / CR 904.8), THEN turns it face down
//!   and removes it from the command zone, so the normal post-action / SBA-loop
//!   trigger scan — which only inspects objects currently in the command zone —
//!   never sees the departed scheme and cannot double-collect. No special
//!   pipeline handling is needed: this is the same leave-the-command-zone
//!   self-collect pattern `planechase::planeswalk` uses.
//!
//! The two-scheme-deck Supervillain Rumble option (CR 904.12) is deferred: this
//! module models the single-archenemy game (CR 904.2a).

use serde::{Deserialize, Serialize};

use crate::game::static_abilities::{
    check_static_ability, transient_grants_static_mode_to_object, StaticCheckContext,
};
use crate::types::ability::ChosenAttribute;
use crate::types::card::PrintedCardRef;
use crate::types::card_printing::SharedPrinting;
use crate::types::card_type::{CoreType, Supertype};
use crate::types::display_only::DisplayOnly;
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, WaitingFor};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::statics::StaticMode;
use crate::types::triggers::TriggerMode;

/// One set-in-motion of a scheme this game, recorded by value when it happens
/// (CR 701.32b / CR 904.9), including a scheme that was already face up.
///
/// The identity is snapshotted rather than referenced by `ObjectId` because a
/// non-ongoing scheme returns face down to the bottom of the scheme deck
/// (CR 904.10), where viewer filtering redacts the object. The card was face up
/// to every player when it was set in motion, so the record carries only public
/// information and no hidden scheme-deck identity or position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemeHistoryEntry {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printed_ref: Option<PrintedCardRef>,
    /// Display-only: a printing has no effect on game play (CR 203.1 + CR 206.1).
    #[serde(default, skip_serializing_if = "DisplayOnly::is_none")]
    pub printing: DisplayOnly<Option<SharedPrinting>>,
    /// The turn on which the scheme was set in motion.
    pub turn_number: u32,
}

/// CR 314: True when the object is a scheme card.
pub fn is_scheme_object(state: &GameState, id: ObjectId) -> bool {
    state
        .objects
        .get(&id)
        .is_some_and(|o| o.card_types.core_types.contains(&CoreType::Scheme))
}

/// CR 904.9: The top card of the archenemy's scheme deck (front = top), or
/// `None` if the scheme deck is empty.
pub fn top_scheme(state: &GameState) -> Option<ObjectId> {
    state.scheme_deck.front().copied()
}

/// CR 904.9 / CR 904.11: The schemes currently set in motion — command-zone
/// scheme cards that are face up. Returns a `Vec` because ongoing schemes
/// (CR 904.11) accumulate: more than one scheme can be face up at once, unlike
/// Planechase's single active plane.
pub fn active_schemes(state: &GameState) -> Vec<ObjectId> {
    state
        .command_zone
        .iter()
        .copied()
        .filter(|&id| {
            is_scheme_object(state, id) && state.objects.get(&id).is_some_and(|o| !o.face_down)
        })
        .collect()
}

/// CR 101.2 + CR 701.32a: True when an active `CantSetSchemeInMotion`
/// prohibition (All in Good Time) covers `scheme_id`. Consults both
/// permanent-sourced statics and spell-applied transient grants, mirroring
/// the life-lock helpers.
pub(crate) fn scheme_setting_in_motion_prohibited(state: &GameState, scheme_id: ObjectId) -> bool {
    check_static_ability(
        state,
        StaticMode::CantSetSchemeInMotion,
        &StaticCheckContext {
            target_id: Some(scheme_id),
            ..Default::default()
        },
    ) || transient_grants_static_mode_to_object(
        state,
        scheme_id,
        &StaticMode::CantSetSchemeInMotion,
    )
}

/// CR 904.9 / CR 701.32b: Set the top scheme of the archenemy's scheme deck in
/// motion — move it off the top of the scheme deck and turn it face up in the
/// command zone.
///
/// No-op outside an Archenemy game (no archenemy designated) or when the scheme
/// deck is empty. Otherwise the top scheme is popped from `scheme_deck`, turned
/// face up, stamped with the archenemy as its controller (CR 314.5: the
/// controller of a face-up scheme is its owner — the archenemy — so its
/// "you"-scoped SetInMotion trigger resolves for the archenemy), and pushed
/// into the command zone.
///
/// CR 603.2 / CR 603.3: the `SchemeSetInMotion` event triggers the scheme's
/// "When you set this scheme in motion" ability (`SetInMotion`). The turn-based
/// action itself doesn't use the stack (CR 904.9). This function does NOT
/// self-collect the trigger: its only caller, `finish_enter_phase`, is followed by
/// the precombat-main arm of `turns::auto_advance_once`, which holds and claims
/// the triggers of the events after the phase's entry event and places them with
/// the phase's other first-main triggers (CR 703.4e + CR 117.3a + CR 603.3b).
/// Self-collecting here in addition would double-collect.
pub fn set_in_motion(state: &mut GameState, events: &mut Vec<GameEvent>) {
    let Some(archenemy) = crate::game::topology::archenemy(state).or(state.archenemy) else {
        return;
    };
    // CR 101.2 + CR 701.32a + CR 904.9: a "can't be set in motion"
    // prohibition skips the turn-based action entirely — the scheme stays on
    // top of the scheme deck and no event fires.
    if let Some(&scheme_id) = state.scheme_deck.front() {
        if scheme_setting_in_motion_prohibited(state, scheme_id) {
            return;
        }
    }
    // CR 701.32b: move the scheme off the top of the scheme deck.
    let Some(scheme_id) = state.scheme_deck.pop_front() else {
        return;
    };
    // CR 701.32b / CR 314.5: turn it face up and stamp the archenemy as its
    // controller so its "you"-scoped triggers resolve for the archenemy.
    if let Some(obj) = state.objects.get_mut(&scheme_id) {
        obj.face_down = false;
        obj.controller = archenemy;
    }
    record_set_in_motion(state, scheme_id);
    // CR 314.2 / CR 904.9: the scheme stays in the command zone, now face up.
    // allow-raw-zone: scheme-deck promotion stays in command zone (CR 314.2 + CR 904.4).
    state.command_zone.push_back(scheme_id);

    // CR 904.9 / CR 701.32b: announce that the scheme was set in motion. The
    // precombat-main arm holds the SetInMotion trigger (see the doc above), so this
    // function must not self-collect it. The scheme's "as" choices are made by the
    // precombat-main arm of `turns::auto_advance_once`, which returns their prompt
    // (a prompt raised here would not survive the pass pipeline's `sync_waiting_for`).
    let event = GameEvent::SchemeSetInMotion {
        player_id: archenemy,
        scheme_id,
    };
    events.push(event);
}

/// CR 701.32b: snapshot the public display identity of `scheme_id` and the
/// current turn into `GameState::scheme_history`. Called for every
/// set-in-motion, including "set that scheme in motion again" on a scheme that
/// is already face up, which CR 701.32b counts as setting it in motion.
fn record_set_in_motion(state: &mut GameState, scheme_id: ObjectId) {
    let Some(obj) = state.objects.get(&scheme_id) else {
        return;
    };
    let entry = SchemeHistoryEntry {
        name: obj.name.clone(),
        printed_ref: obj.printed_ref.clone(),
        printing: obj.printing.clone(),
        turn_number: state.turn_number,
    };
    state.scheme_history.push_back(entry);
}

/// CR 701.32b / CR 904.9: re-fire a face-up scheme's "when you set this scheme
/// in motion" abilities (My Laughter Echoes: "set that scheme in motion
/// again"). The scheme is already face up in the command zone — the
/// turn-based action's zone move already happened — so this only emits a fresh
/// `SchemeSetInMotion` event, which the post-action scan collects exactly like
/// the original (including "as" choices via
/// `resolve_pending_as_set_in_motion_choices`). No-op unless the scheme is
/// face up in the command zone: the only reachable state, since the CR 904.10
/// SBA waits while scheme triggers are on the stack and this effect only
/// resolves inside one.
pub fn set_in_motion_again(
    state: &mut GameState,
    scheme_id: ObjectId,
    player_id: PlayerId,
    events: &mut Vec<GameEvent>,
) {
    let face_up_in_command = state.command_zone.contains(&scheme_id)
        && state
            .objects
            .get(&scheme_id)
            .is_some_and(|obj| !obj.face_down);
    if !face_up_in_command {
        return;
    }
    // CR 101.2 + CR 701.32a: re-setting a scheme in motion is still setting
    // it in motion — the prohibition suppresses the re-fire too.
    if scheme_setting_in_motion_prohibited(state, scheme_id) {
        return;
    }
    record_set_in_motion(state, scheme_id);
    events.push(GameEvent::SchemeSetInMotion {
        player_id,
        scheme_id,
    });
}

/// CR 904.9 + CR 603.1: resolve "as you set this scheme in motion" choices
/// (Bow to My Command) for the `SchemeSetInMotion` events in this scan batch.
/// Called by the precombat-main arm of `turns::auto_advance_once` right after the scheme
/// action's triggers are held and before the lore counters (CR 703.4f); a prompt it raises
/// pauses the phase, which resumes at the answer's priority boundary (`GameState::step_entry_resume`).
/// It reads the raw events, so the precombat-main arm's claim on the occurrence does not
/// hide it. The scheme's "when" triggers are already held by that arm; no printed scheme
/// has both an "as" and a "when" set-in-motion ability. The choice never touches the stack.
///
/// Stops at the first pause or pre-existing prompt: a second prompt would clobber the first.
/// One set-in-motion per phase entry; the earlier prompt is preserved.
///
/// Depth 0 is sound here: `set_in_motion` runs only from
/// `finish_enter_phase`, and phase boundaries never occur mid-resolution, so
/// no outer resolution's ledgers can be clobbered by the fresh prelude.
pub(crate) fn resolve_pending_as_set_in_motion_choices(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    event_start: usize,
) {
    let schemes: Vec<ObjectId> = events[event_start..]
        .iter()
        .filter_map(|event| match event {
            GameEvent::SchemeSetInMotion { scheme_id, .. } => Some(*scheme_id),
            _ => None,
        })
        .collect();
    for scheme_id in schemes {
        if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        // CR 607.2d: the "as" choice is linked to THIS set-in-motion action.
        // Object anchors accumulate across resolutions, and `chosen_player`
        // reads the first entry — so a recycled scheme (abandoned, then set
        // in motion again) would otherwise keep its stale choice shadowing
        // the fresh one. Drop prior chosen players before resolving; other
        // attribute kinds belong to other choices and are left untouched.
        // (Bow's `Choose { Opponent }` is the only "as" shape today; a future
        // shape persisting another kind must extend this clearing.)
        if let Some(obj) = state.objects.get_mut(&scheme_id) {
            obj.chosen_attributes
                .retain(|attr| !matches!(attr, ChosenAttribute::Player(_)));
        }
        resolve_scheme_as_choices(state, scheme_id, events);
    }
}

/// Resolve one scheme's `AsSetInMotion` choices inline. Reads
/// `trigger_definitions` directly (not the trigger-suppression-aware active
/// scan): an "as" choice is not a triggered ability, so triggered-ability
/// suppressors must not stop it. A fizzled choice must not un-set the scheme.
fn resolve_scheme_as_choices(
    state: &mut GameState,
    scheme_id: ObjectId,
    events: &mut Vec<GameEvent>,
) {
    let defs: Vec<_> = state
        .objects
        .get(&scheme_id)
        .map(|obj| {
            obj.trigger_definitions
                .iter_all()
                .filter(|entry| matches!(entry.definition().mode, TriggerMode::AsSetInMotion))
                .map(|entry| entry.definition().clone())
                .collect()
        })
        .unwrap_or_default();
    for def in defs {
        let Some(obj) = state.objects.get(&scheme_id) else {
            break;
        };
        let source_context = crate::game::triggers::trigger_source_context_for_latch(state, obj);
        let ability = crate::game::triggers::build_triggered_ability_from_context(
            state,
            &def,
            &source_context,
            None,
        );
        let _ = crate::game::effects::resolve_ability_chain(state, &ability, events, 0);
        if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
    }
}

/// CR 904.10 / CR 314.6: True if any scheme's triggered ability is on the stack
/// or waiting to be put on the stack (i.e. deferred but not yet on the stack).
/// While any such ability exists, the abandon state-based action does nothing.
pub fn scheme_trigger_on_stack_or_pending(
    state: &GameState,
    waiting: &[crate::game::triggers::PendingTriggerContext],
) -> bool {
    // CR 904.10: "on the stack" — any stack entry sourced from a scheme.
    let on_stack = state
        .stack
        .iter()
        .any(|entry| is_scheme_object(state, entry.source_id));
    // CR 904.10: "waiting to be put on the stack" — any trigger in the caller's
    // waiting batch or the deferred queue whose pending source is a scheme.
    let pending = waiting
        .iter()
        .chain(state.deferred_triggers.iter())
        .any(|d| is_scheme_object(state, d.pending.source_id));
    on_stack || pending
}

fn turn_face_down_to_bottom_of_scheme_deck(state: &mut GameState, scheme_id: ObjectId) {
    if let Some(obj) = state.objects.get_mut(&scheme_id) {
        obj.face_down = true;
    }
    // allow-raw-zone: scheme-deck rotation stays in command zone (CR 314.2 + CR 904.4).
    state.command_zone.retain(|&id| id != scheme_id);
    state.scheme_deck.push_back(scheme_id);
}

/// CR 701.33a-b: Abandon a face-up ongoing scheme — turn it face down and put
/// it on the bottom of its owner's scheme deck.
///
/// CR 603.2 / CR 603.3: the `SchemeAbandoned` event triggers the scheme's "When
/// you abandon this scheme" ability (`Abandoned`). This function self-collects
/// that trigger (single authority): CR 314.4 / CR 904.8 require the trigger to
/// be collected while the scheme is still face up in the command zone, and only
/// then is the scheme turned face down and removed from the command zone. The
/// normal post-action / SBA-loop trigger scan inspects only objects currently in
/// the command zone, so once the scheme departs no later scan can re-collect
/// `SchemeAbandoned` — no pipeline filtering is required. This mirrors
/// `planechase::planeswalk`.
pub fn abandon(state: &mut GameState, scheme_id: ObjectId, events: &mut Vec<GameEvent>) {
    // CR 701.33a: only face-up ongoing schemes may be abandoned.
    if !state.objects.get(&scheme_id).is_some_and(|obj| {
        !obj.face_down && obj.card_types.supertypes.contains(&Supertype::Ongoing)
    }) {
        return;
    }

    // CR 904.7 / CR 314.5: the owner/controller of a scheme is the archenemy.
    let owner = state
        .archenemy
        .or_else(|| crate::game::topology::archenemy(state))
        .or_else(|| state.objects.get(&scheme_id).map(|o| o.controller));

    // CR 701.33b: announce that the ongoing scheme was abandoned.
    let event = GameEvent::SchemeAbandoned {
        player_id: owner.unwrap_or(state.active_player),
        scheme_id,
    };
    events.push(event.clone());

    // CR 314.4 / CR 904.8 + CR 603.2 / CR 603.3: a scheme's triggered abilities
    // may trigger only while it is face up in the command zone, so collect its
    // "when you abandon this scheme" trigger while the scheme is still face up —
    // BEFORE the face-down flip below. This self-collect is the single authority
    // for the `Abandoned` trigger because the scheme leaves the command zone
    // immediately below, and every later trigger scan only inspects objects still
    // in the command zone; no scan can re-collect `SchemeAbandoned` after this
    // point, so no pipeline filtering is required (same pattern as
    // `planechase::planeswalk`).
    crate::game::triggers::collect_triggers_into_deferred(state, &[event]);

    // CR 701.33b / CR 314.2: now turn the scheme face down and put it on the
    // bottom of its owner's scheme deck (front = top), removing it from the
    // active command-zone view.
    turn_face_down_to_bottom_of_scheme_deck(state, scheme_id);
}

/// CR 904.10 / CR 314.6: State-based action — a face-up non-ongoing scheme card
/// in the command zone, with no scheme triggered ability on the stack or
/// waiting to be put on the stack, is turned face down and put on the bottom of
/// its owner's scheme deck. This is not an abandon action: CR 701.33a allows
/// only face-up ongoing schemes to be abandoned.
///
/// Gated on an Archenemy game (`archenemy.is_some()`). Ongoing schemes
/// (CR 904.11) are exempt — they stay face up until an ability abandons them.
/// Mirrors `planechase::check_phenomenon_planeswalk_sba`: records that an action
/// was performed so the SBA fixpoint loop re-checks.
pub fn check_scheme_abandon_sba(
    state: &mut GameState,
    _events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    waiting: &[crate::game::triggers::PendingTriggerContext],
) {
    if crate::game::topology::archenemy(state)
        .or(state.archenemy)
        .is_none()
    {
        return;
    }
    // CR 904.10: do nothing while any scheme's triggered ability is on the stack
    // or waiting to be put on the stack.
    if scheme_trigger_on_stack_or_pending(state, waiting) {
        return;
    }
    // CR 904.10 / CR 904.11: turn every face-up non-ongoing scheme face down
    // and put it on the bottom of the scheme deck; ongoing schemes are exempt.
    // Collect first to avoid borrowing `state` while mutating.
    let to_turn_down: Vec<ObjectId> = active_schemes(state)
        .into_iter()
        .filter(|&id| {
            state
                .objects
                .get(&id)
                .is_some_and(|o| !o.card_types.supertypes.contains(&Supertype::Ongoing))
        })
        .collect();
    for scheme_id in to_turn_down {
        turn_face_down_to_bottom_of_scheme_deck(state, scheme_id);
        *any_performed = true;
    }
}
