//! Extension trait that adds `CardDatabase`-backed helpers to `GameScenario`.
//!
//! Kept separate from `scenario.rs` to preserve that module's "zero filesystem
//! dependencies" contract. Import `GameScenarioDbExt` explicitly to signal that
//! a test uses real parsed card data (and thus detects parser regressions).
//!
//! # Example
//! ```ignore
//! use engine::game::scenario_db::GameScenarioDbExt;
//!
//! let db = CardDatabase::from_export(&data_dir).unwrap();
//! let mut scenario = GameScenario::new();
//! scenario.at_phase(Phase::PreCombatMain);
//! let bolt_id = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, &db);
//! ```

use crate::database::card_db::CardDatabase;
use crate::game::deck_loading::create_object_from_card_face;
use crate::game::printed_cards::populate_back_face_if_dfc;
use crate::game::scenario::GameScenario;
use crate::game::zones::{add_to_zone, remove_from_zone};
use crate::types::game_state::{GameState, WaitingFor};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

/// Pre-existing-permanent setup: `add_real_card` models a card that entered on a
/// prior turn, so any deferred as-enters `NamedChoice` / counter-branch prompt
/// surfaced during the zone pipeline is abandoned without applying a value.
fn abandon_as_enters_choice_for_scenario_setup(
    state: &mut GameState,
    controller: PlayerId,
) -> bool {
    // CR 614.12a: a pre-entry as-enters choice parks the entry itself. Finish
    // the entry with nothing chosen: mark the choice applied and resume the
    // parked delivery through the shared replacement resume.
    if crate::game::replacement::pending_entry_named_choice_is_live(state)
        || crate::game::replacement::pending_entry_copy_choice_is_live(state)
    {
        let pending = state
            .pending_replacement
            .as_mut()
            .expect("a live pre-entry choice owns the pending replacement");
        pending.pin_delivery_boundary();
        let rid = pending.candidates[0];
        pending.proposed.mark_applied(rid);
        let mut events = Vec::new();
        if crate::game::engine_replacement::handle_replacement_choice(state, 0, &mut events)
            .is_err()
        {
            return false;
        }
        // Another as-enters prompt of the same entry is abandoned the same way.
        if !abandon_as_enters_choice_for_scenario_setup(state, controller) {
            state.waiting_for = WaitingFor::Priority { player: controller };
        }
        return true;
    }
    if !matches!(
        state.waiting_for,
        WaitingFor::NamedChoice { .. } | WaitingFor::ChooseOneOfBranch { .. }
    ) {
        return false;
    }
    state.deferred_entry_events.clear();
    // The abandoned as-enters prompt owns any token battlefield entry parked by this setup, and
    // nothing will reach a realization point for it once the prompt is dropped.
    state.pending_token_battlefield_entry = None;
    state.waiting_for = WaitingFor::Priority { player: controller };
    true
}

/// Extends `GameScenario` with `CardDatabase`-backed card placement.
///
/// Methods here use the real parser output stored in the database, so any
/// parser regression that alters a card's abilities will break tests that
/// add that card via these helpers. This is intentional — it makes parser
/// coverage part of integration test coverage.
pub trait GameScenarioDbExt {
    /// Add a card from the database to a player's chosen zone.
    ///
    /// Looks up the card by name (case-insensitive, matches the first face).
    /// Panics if the card is not found in the database.
    ///
    /// Creatures placed on the `Battlefield` are not summoning-sick by default
    /// (entered the previous turn), matching the behavior of `add_creature`.
    fn add_real_card(
        &mut self,
        player: PlayerId,
        name: &str,
        zone: Zone,
        db: &CardDatabase,
    ) -> ObjectId;
}

impl GameScenarioDbExt for GameScenario {
    fn add_real_card(
        &mut self,
        player: PlayerId,
        name: &str,
        zone: Zone,
        db: &CardDatabase,
    ) -> ObjectId {
        let face = db
            .get_face_by_name(name)
            .unwrap_or_else(|| panic!("card '{}' not found in CardDatabase", name));

        // create_object_from_card_face places the object in Zone::Library
        let id = create_object_from_card_face(&mut self.state, face, player);
        populate_back_face_if_dfc(self.state.objects.get_mut(&id).unwrap(), db, face);

        // Move from Library to the requested zone
        remove_from_zone(&mut self.state, id, Zone::Library, player);
        if zone == Zone::Battlefield {
            let mut events = Vec::new();
            let req = crate::game::zone_pipeline::ZoneMoveRequest::effect(id, zone, id);
            match crate::game::zone_pipeline::move_object(&mut self.state, req, &mut events) {
                crate::game::zone_pipeline::ZoneMoveResult::Done => {}
                crate::game::zone_pipeline::ZoneMoveResult::NeedsChoice(_) => {
                    if !abandon_as_enters_choice_for_scenario_setup(&mut self.state, player) {
                        panic!(
                            "add_real_card battlefield entry for '{}' paused on an unsupported as-enters choice",
                            name
                        );
                    }
                }
                crate::game::zone_pipeline::ZoneMoveResult::NeedsAuraAttachmentChoice => {
                    panic!(
                        "add_real_card battlefield entry for '{}' paused on an aura attachment choice",
                        name
                    );
                }
            }
        } else {
            add_to_zone(&mut self.state, id, zone, player);
            self.state.objects.get_mut(&id).unwrap().zone = zone;
        }

        // Creatures entering the battlefield are not summoning-sick by default
        if zone == Zone::Battlefield {
            let entered_turn = self.state.turn_number.saturating_sub(1);
            let obj = self.state.objects.get_mut(&id).unwrap();
            obj.entered_battlefield_turn = Some(entered_turn);
            // Pre-existing permanent — see `scenario::add_creature`.
            obj.summoning_sick = false;

            // CR 603.6a: `add_real_card` uses `create_object_from_card_face` +
            // `add_to_zone`, bypassing `move_to_zone` ETB registration. Re-index
            // once the printed face (including cumulative upkeep) is applied.
            crate::game::trigger_index::reindex_object_triggers(&mut self.state, id);
        }

        id
    }
}
