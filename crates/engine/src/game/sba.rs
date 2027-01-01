use crate::game::object_reads::Reader;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::game::functioning_abilities::{any_functioning_static_mode, static_kind_present};
use crate::game::layers;
use crate::game::replacement::{self, ReplacementResult};
use crate::game::zone_pipeline::{
    self, ApprovedZoneChange, DeliveryCtx, ExileLinkSpec, ZoneDeliveryResult, ZoneMoveRequest,
    ZoneMoveResult,
};
use crate::types::ability::{ControllerRef, FilterProp, TargetFilter, TypedFilter};
use crate::types::card_type::{CoreType, Supertype};
use crate::types::counter::CounterType;
use crate::types::events::{GameEvent, LossReason};
use crate::types::game_state::{
    CommanderDamageEntry, GameState, WaitingFor, ZoneChangeAnnouncement,
};
use crate::types::identifiers::ObjectId;
use crate::types::keywords::Keyword;
use crate::types::match_config::MatchPhase;
use crate::types::player::PlayerId;
use crate::types::proposed_event::ProposedEvent;
use crate::types::statics::{RuleModExemptionAction, StaticMode};
use crate::types::zones::Zone;

use super::elimination::{DepartureResume, DepartureTriggers, LookedBackDeparture};
use super::filter::{matches_target_filter, FilterContext};
use super::speed::set_speed;
use super::zones;

const MAX_SBA_ITERATIONS: u32 = 9;

// CR 704.5j / CR 704.5i: the two concrete rule-modification SBA exemption modes.
const LEGEND_RULE_EXEMPTION: StaticMode = StaticMode::RuleModExemption {
    action: RuleModExemptionAction::LegendRule,
};
const ZERO_LOYALTY_EXEMPTION: StaticMode = StaticMode::RuleModExemption {
    action: RuleModExemptionAction::ZeroLoyalty,
};
// CR 704.5a / CR 704.5b: the two player-loss exemption modes.
const ZERO_LIFE_EXEMPTION: StaticMode = StaticMode::RuleModExemption {
    action: RuleModExemptionAction::ZeroLife,
};
const EMPTY_LIBRARY_DRAW_EXEMPTION: StaticMode = StaticMode::RuleModExemption {
    action: RuleModExemptionAction::EmptyLibraryDraw,
};

fn live_battlefield_object<'a>(
    state: &'a GameState,
    id: &ObjectId,
) -> Option<&'a crate::game::game_object::GameObject> {
    state.objects.get(id).filter(|obj| {
        // CR 702.26b: phased-out permanents are treated as though they don't exist.
        obj.zone == Zone::Battlefield && obj.is_phased_in()
    })
}

fn live_battlefield_object_mut<'a>(
    state: &'a mut GameState,
    id: &ObjectId,
) -> Option<&'a mut crate::game::game_object::GameObject> {
    state.objects.get_mut(id).filter(|obj| {
        // CR 702.26b: phased-out permanents are treated as though they don't exist.
        obj.zone == Zone::Battlefield && obj.is_phased_in()
    })
}

/// CR 205.3q + CR 310.3: does this permanent have the Siege battle type?
/// ("Battles have a unique subtype, called a battle type.")
///
/// Single authority for the Siege test inside this state-based-action sweep, so
/// the CR 704.5v zero-defense deferral and the CR 310.12a protector-legality
/// rule can never disagree about what a Siege is. Reads the layer-derived
/// `card_types` rather than `base_card_types`, so a type-changing effect that
/// grants or removes the Siege battle type is honored.
fn has_siege_type(obj: &crate::game::game_object::GameObject) -> bool {
    obj.card_types.subtypes.iter().any(|s| s == "Siege")
}

/// CR 704.4: state-based actions pay no attention to what happens during the
/// resolution of a spell or ability. An entry that is mid-resolution — parked on
/// a CR 616.1 replacement-ordering choice, or on a CR 303.4f Aura-host choice —
/// is not yet the thing that entered, so the object-destroying SBAs (notably the
/// CR 704.5m unattached-Aura sweep) must not see it.
///
/// NOT `effects::waits_for_resolution_choice`, though the two overlap on
/// `ReturnAsAuraTarget`. That predicate answers a different question — "must a
/// chained sub-ability be stashed as a CR 608.2c continuation across this
/// window?" — and answers it for some sixty prompt variants (Scry, Discard,
/// Search, …). Reusing it here would suppress the CR 704.5 SBAs across every one
/// of them, a behavior change with nothing to do with an in-flight ENTRY. It
/// also cannot express the other half of this gate: `pending_replacement`, which
/// is a parked event rather than a `WaitingFor` variant at all.
fn mid_resolution_entry_pauses_sba(state: &GameState) -> bool {
    // CR 704.4: a resolution carrier that is paused on a player prompt (an
    // "each opponent may sacrifice" fan-out waiting on the next opponent, for
    // instance) is reached only by the sandbox's explicit check; the player-loss
    // safety net in `reconcile_terminal_result` waits for it. The prompt-owning SBAs below (CR 903.9a
    // commander zone return, CR 704.5j legend rule) would overwrite that
    // paused prompt with their own, orphaning the carrier and its parked frames
    // until `start_next_turn` rejects the turn. Every deferred SBA (CR 704.3)
    // reruns on the ordinary priority-gated pass once the resolution completes;
    // commander eligibility is state-derived, so the owner is still offered the
    // choice then. A carrier inside a Priority window is NOT paused: the
    // CR 725.1c / CR 725.2c checks run by `end_the_turn` and
    // `end_combat_phase` keep their full SBA pass when the effect resolves
    // from the stack. The same effects resolved from an accepted optional
    // prompt (`resolve_optional_effect_decision` runs before the handler
    // restores Priority) are a documented deferral: their object SBAs run on
    // the next priority-gated pass instead.
    let paused_on_prompt = state.resolving_stack_entry.is_some()
        && !matches!(state.waiting_for, WaitingFor::Priority { .. });
    paused_on_prompt
        || state.pending_replacement.is_some()
        // CR 704.3 + CR 704.4: an unfinished retained event owns this check.
        || state.resolution_stack.staged_batch_owners().next().is_some()
        || matches!(state.waiting_for, WaitingFor::ReturnAsAuraTarget { .. })
}

/// CR 704.3: Run state-based actions in a fixpoint loop until no more actions are performed,
/// capped at MAX_SBA_ITERATIONS.
pub fn check_state_based_actions(state: &mut GameState, events: &mut Vec<GameEvent>) {
    let _ = run_state_based_actions(state, events, &[], DepartureTriggers::ScannedByCaller);
}

/// CR 704.3 + CR 117.2e: [`check_state_based_actions`] for the player-loss
/// safety net, which can run while other work is parked on a player's
/// replacement choice. Reports a departure that canceled that pause, so the
/// caller finishes the parked work before any player receives priority. The
/// count is the tail of deferred triggers collected by this call's departures.
pub(crate) fn check_state_based_actions_reporting_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> (DepartureResume, usize) {
    let (resume, queued, _) =
        run_state_based_actions(state, events, &[], DepartureTriggers::ScannedByCaller);
    (resume, queued)
}

/// CR 704.3 + CR 117.5: [`check_state_based_actions`] inside a post-action pass, which places
/// what is waiting to be put on the stack at its own settle.
///
/// Returns how many triggered abilities a player's departure in it queued: the last that
/// many contexts of `deferred_triggers`.
pub(crate) fn check_state_based_actions_in_pass(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> usize {
    run_state_based_actions(state, events, &[], DepartureTriggers::PlacedByPass).1
}

/// CR 514.3a: even an eventless state-based action opens cleanup priority.
/// Also retain the departure-queued tail count for the caller's trigger-batch ownership.
pub(super) fn perform_cleanup_sbas(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> (usize, bool) {
    let (_, queued, performed) =
        run_state_based_actions(state, events, &[], DepartureTriggers::PlacedByPass);
    (queued, performed)
}

/// CR 704.3 + CR 704.5v + CR 510.3a: run state-based actions in a fixpoint loop
/// until no more actions are performed, capped at MAX_SBA_ITERATIONS, for a
/// caller that holds abilities that have triggered but are not yet on the
/// stack (e.g. a CR 510.3a combat-damage batch still being collected). Those
/// abilities are visible to the CR 704.5v Siege deferral in `check_zero_defense`
/// as if they were already on the stack.
pub(crate) fn check_state_based_actions_with_waiting_triggers(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    waiting: &[crate::game::triggers::PendingTriggerContext],
) -> usize {
    run_state_based_actions(state, events, waiting, DepartureTriggers::ScannedByCaller).1
}

fn run_state_based_actions(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    waiting: &[crate::game::triggers::PendingTriggerContext],
    departures: DepartureTriggers,
) -> (DepartureResume, usize, bool) {
    // CR 104.1 + CR 704.3: a game that has already ended is terminal, and no
    // player will receive priority again — so no state-based actions are
    // performed. Without this guard the player-loss collectors below would run
    // after the winning effect recorded `GameOver` and eliminate the player the
    // effect just named the winner when the same resolution also set a loss
    // condition (an empty-library draw resolving into "you win the game" —
    // Fblthp, Impossibly Lost; issue #10451). `game_end` is the CR 104.1
    // terminal record, written only by `elimination::end_game`; the
    // `WaitingFor::GameOver` arm also covers a restored/terminal wait whose
    // record predates the field. `match_phase` covers the persisted Bo3
    // between-games boundary: `game_end` is `#[serde(skip)]`, so a restored
    // state keeps the prior winner's serialized empty-library flag but loses
    // the record, and the next `SubmitSideboard` would otherwise run this net
    // against that earlier game's winner. This is the same InGame predicate
    // `elimination::check_game_over` uses.
    if state.game_end.is_some()
        || state.match_phase != MatchPhase::InGame
        || matches!(state.waiting_for, WaitingFor::GameOver { .. })
    {
        return (DepartureResume::Settled, 0, false);
    }
    let mut departed = Vec::new();
    let mut iteration_starts = Vec::new();
    let mut held_by_earlier_checks = Vec::new();
    let (resume, performed) = run_state_based_action_iterations(
        state,
        events,
        waiting,
        departures,
        &mut departed,
        &mut iteration_starts,
        &mut held_by_earlier_checks,
    );
    // CR 603.3b: what the earlier checks' departures triggered joins the queue
    // now, ahead of the last check's, as one batch with the caller's own.
    // CR 800.4d: an ability whose controller left in a later check is removed.
    let held_by_earlier_checks =
        crate::game::triggers::retire_departed_controller_contexts(state, held_by_earlier_checks);
    let queued_by_earlier_iterations = held_by_earlier_checks.len();
    crate::game::triggers::defer_pending(state, held_by_earlier_checks);
    // CR 704.3 + CR 603.10a: the state-based-action event is complete and stamped
    // as one simultaneous event, so the abilities a player's departure in it
    // triggered are collected now, once, against the observers latched before
    // that departure. A game that ended triggers nothing (`collect`, CR 104.1).
    // CR 704.3: a departure's simultaneous event ends where the next iteration
    // of the check began, or with the check.
    let queued: usize = departed
        .into_iter()
        .map(|departure| {
            let batch_end = iteration_starts
                .iter()
                .copied()
                .find(|start| *start >= departure.departure_end())
                .unwrap_or(events.len());
            departure.collect(state, events, batch_end)
        })
        .sum();
    (resume, queued + queued_by_earlier_iterations, performed)
}

fn run_state_based_action_iterations(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    waiting: &[crate::game::triggers::PendingTriggerContext],
    departures: DepartureTriggers,
    departed: &mut Vec<LookedBackDeparture>,
    iteration_starts: &mut Vec<usize>,
    held_by_earlier_checks: &mut Vec<crate::game::triggers::PendingTriggerContext>,
) -> (DepartureResume, bool) {
    // CR 604.2: Re-evaluate layers so computed P/T reflects current static abilities.
    if state.layers_dirty.is_dirty() {
        // Snapshot P/T before layer re-evaluation for delta logging.
        let pt_snapshot: Vec<(crate::types::identifiers::ObjectId, i32, i32)> = state
            .battlefield
            .iter()
            .filter_map(|&id| {
                let obj = state.objects.get(&id)?;
                Some((
                    id,
                    obj.power(Reader::Outside)?,
                    obj.toughness(Reader::Outside)?,
                ))
            })
            .collect();

        layers::flush_layers(state);

        // Emit events for P/T changes (creatures only — skip objects that lost P/T).
        for (id, old_p, old_t) in &pt_snapshot {
            if let Some(obj) = state.objects.get(id) {
                if let (Some(new_p), Some(new_t)) =
                    (obj.power(Reader::Outside), obj.toughness(Reader::Outside))
                {
                    if new_p != *old_p || new_t != *old_t {
                        events.push(GameEvent::power_toughness_change(
                            *id,
                            obj.incarnation,
                            crate::types::events::PowerToughnessChangeKind::LayerReevaluation,
                            (*old_p, *old_t),
                            (new_p, new_t),
                        ));
                    }
                }
                // If P/T became None (lost creature type), skip — not meaningful for log.
            }
        }
    }

    // CR 117.5 + CR 704.3 + CR 603.2: inside a post-action pass, control changes
    // derived before this check (an SBA earlier in the loop put an Aura into a
    // graveyard, CR 704.5m) are published into the batch the pass collects
    // before priority. Other callers do not scan this buffer, so their changes
    // stay queued for the next scanned drain or the action-return drain.
    if departures == DepartureTriggers::PlacedByPass {
        layers::publish_layer_control_changes(state, events);
    }

    let mut performed = false;
    for _ in 0..MAX_SBA_ITERATIONS {
        let mut any_performed = false;
        let iteration_events_start = events.len();
        // CR 704.3 + CR 603.10: each check is its own event, and what a
        // departure in an earlier check triggered is read in the game
        // immediately after that check, before this one changes it (a player
        // this check removes takes their permanents with them).
        // The collected abilities are held out of the queue until the checks
        // are over: a later check's elimination drains the queue, and these
        // belong to the batch of the caller that runs the checks.
        let first_collected = state.deferred_triggers.len();
        for departure in std::mem::take(departed) {
            departure.collect(state, events, iteration_events_start);
        }
        held_by_earlier_checks.extend(crate::game::triggers::withdraw_deferred(
            state,
            |index, _| index >= first_collected,
        ));
        iteration_starts.push(iteration_events_start);

        // CR 704.3: state-based actions are performed simultaneously from the
        // check-start state, and the check is repeated. Build this check's
        // battlefield snapshot and freeze rule-modification SBA exemptions from
        // it before boss-stage clear, player elimination, or any battlefield-
        // mutating SBA (creature deaths) can remove an exemption's source, and
        // reuse both for every consumer later in this iteration.
        let battlefield_snapshot = state.battlefield_phased_in_ids();
        crate::game::perf_counters::record_sba_battlefield_snapshot_build();
        let has_battlefield_sbas = !battlefield_snapshot.is_empty();
        if !has_battlefield_sbas {
            crate::game::perf_counters::record_sba_empty_battlefield_short_circuit();
        }
        let exemption_snapshot = if has_battlefield_sbas {
            RuleModExemptionSnapshot::capture(state, &battlefield_snapshot)
        } else {
            RuleModExemptionSnapshot::default()
        };

        // CR 704.3 + CR 104.4a + CR 704.5a-c + CR 704.6c: Every player-loss
        // condition met in this single SBA check forms ONE simultaneous event.
        // Collect all losers across the conditions, then eliminate them together
        // so the game-over check sees the true post-event living set — a draw
        // (winner: None) when all remaining players lose at once, instead of
        // crowning whichever player happened to be eliminated first.
        // Turtle Team-Up: a Boss stage clearing (life hit zero on a non-final
        // stage) exiles the deployed Bosses, resets Boss life, and deploys
        // the next stage — BEFORE life losers are collected, so the reset
        // seat is not a loser this pass. On the final stage this returns
        // false and the normal CR 704.5a loss below proceeds (the heroes
        // win). A clear performs game actions, so it counts as SBA progress.
        if super::boss::maybe_clear_boss_stage(state, events) {
            any_performed = true;
        }
        // CR 704.5a-c + CR 704.6c: collect every player-loss SBA from this
        // check before applying any of them.
        let losses = player_losses(state);
        if !losses.is_empty() {
            any_performed = true;
            let outcome = super::elimination::eliminate_players(state, &losses, departures, events);
            let resume = outcome.resume;
            departed.extend(outcome.looked_back);

            // If the game ended (a sole winner or a CR 104.4a draw), stop now.
            if matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
                return (DepartureResume::Settled, true);
            }
            // CR 704.4 + CR 117.2e: the departure canceled the current pause of a
            // resolution that is still under way. Its remaining state-based
            // actions wait for that resolution to finish; the caller resumes it.
            if resume == DepartureResume::ResolutionTail {
                return (resume, true);
            }
        }

        // CR 704.4: state-based actions pay no attention to what happens during
        // the resolution of a spell or ability. If a replacement choice is
        // ALREADY pending when this check runs, an event is paused midway and
        // the object-destroying SBAs below must not fire against a not-yet-settled
        // object. `reconcile_terminal_result`'s player-loss safety net (engine.rs,
        // outside a resolution) or the sandbox can reach here with
        // `pending_replacement` set, at a CR 616.1 replacement-order choice — e.g. a
        // permanent entering as a 0/0 with two order-material "+1/+1 counters" ETB
        // replacements whose application order the controller must choose. Its
        // counters have not landed yet, so running `check_zero_toughness`
        // (CR 704.5f) now would wrongly send the still-entering 0/0 to the
        // graveyard. The normal priority-gated loop always enters with no pending
        // replacement, and the player-loss block above cannot create one, so this
        // guard is inert outside the reconcile path. The player-loss SBAs above
        // have already run (the safety net's sole purpose); the remaining SBAs run
        // on the next pass once the choice is answered. The later
        // `pending_replacement` guard (after lethal-damage) still handles
        // regeneration replacements created *within* this loop.
        if mid_resolution_entry_pauses_sba(state) {
            return (DepartureResume::Settled, performed || any_performed);
        }

        // Not before the guard above: a resolution paused there is one event still under way.
        super::game_record::forget_loss_notes(state);

        // CR 903.9a: A commander in graveyard or exile (since last SBA check) may
        // be put into the command zone by its owner. This pauses the SBA loop to
        // ask the player, similar to the legend rule.
        check_commander_zone_return(state);
        if matches!(state.waiting_for, WaitingFor::CommanderZoneChoice { .. }) {
            return (DepartureResume::Settled, performed || any_performed);
        }

        if has_battlefield_sbas {
            // CR 704.5f-h: Zero-toughness and lethal/deathtouch creature deaths
            // are simultaneous and share one replacement-aware batch.
            check_creature_deaths(state, events, &mut any_performed, &battlefield_snapshot);
        }

        // CR 614.3 / CR 701.19b: If a regeneration replacement choice is pending, pause SBA evaluation.
        if mid_resolution_entry_pauses_sba(state) {
            return (DepartureResume::Settled, performed || any_performed);
        }

        if has_battlefield_sbas {
            // CR 704.5j: If a player controls two or more legendary permanents with the same name,
            // that player chooses one and the rest are put into their owners' graveyards.
            //
            // CR 616.1: the pre-M14 scope moves permanents through the zone
            // pipeline, which can park a replacement-ordering choice —
            // `move_to_graveyard_via_pipeline` requires its caller to bail. Stop
            // the whole pass here so no later SBA acts on the unsettled event.
            // The modern path never reports a stop: it parks its own
            // `ChooseLegend` prompt and moves nothing, so its behavior (and the
            // Aura check that follows it) is unchanged.
            if check_legend_rule(
                state,
                events,
                &mut any_performed,
                &battlefield_snapshot,
                &exemption_snapshot,
            ) == SbaPassControl::Stop
            {
                return (DepartureResume::Settled, performed || any_performed);
            }

            // CR 702.158b: while no space sculptor is live, every sector
            // designation is lost. Runs right after the legend rule so a
            // sculptor that left this pass is already gone. No exemptions
            // param: no wipe-exemption effects exist.
            check_sector_designation_wipe(
                state,
                events,
                &mut any_performed,
                &battlefield_snapshot,
                waiting,
            );
            if mid_resolution_entry_pauses_sba(state) {
                return (DepartureResume::Settled, performed || any_performed);
            }

            // CR 704.5m: If an Aura is attached to an illegal object or player, it is put into
            // its owner's graveyard.
            check_unattached_auras(state, events, &mut any_performed, &battlefield_snapshot);
            if mid_resolution_entry_pauses_sba(state) {
                return (DepartureResume::Settled, performed || any_performed);
            }

            // CR 704.5n: If an Equipment or Fortification is attached to an illegal
            // permanent, it becomes unattached.
            check_unattached_equipment(state, events, &mut any_performed, &battlefield_snapshot);

            // CR 704.5y + CR 303.7a: If a permanent has more than one Role controlled
            // by the same player attached to it, all but the newest go to the
            // graveyard. Runs after unattached_auras so dead-host Roles are already
            // gone — only attached Roles compete for the per-(host, controller) slot.
            check_role_uniqueness(state, events, &mut any_performed, &battlefield_snapshot);
            if mid_resolution_entry_pauses_sba(state) {
                return (DepartureResume::Settled, performed || any_performed);
            }

            // CR 704.5k: If two or more permanents have the world supertype, all but the one
            // that has held it the shortest time (highest timestamp) go to their owners'
            // graveyards; on a tie for newest, all of them do. Global (not per-player) and
            // choiceless — modeled on check_role_uniqueness.
            check_world_rule(state, events, &mut any_performed, &battlefield_snapshot);
            if mid_resolution_entry_pauses_sba(state) {
                return (DepartureResume::Settled, performed || any_performed);
            }

            // CR 704.5i + CR 306.9: If a planeswalker has loyalty 0, it is put into its owner's graveyard.
            check_zero_loyalty(
                state,
                events,
                &mut any_performed,
                &battlefield_snapshot,
                &exemption_snapshot,
            );
            if mid_resolution_entry_pauses_sba(state) {
                return (DepartureResume::Settled, performed || any_performed);
            }

            // CR 704.5v + CR 310.7: a Siege with defense 0 that isn't the source of an
            // ability that has triggered but not yet left the stack is put into its
            // owner's graveyard. CR 704.5w + CR 310.8: a non-Siege battle with defense 0
            // is put into its owner's graveyard with no such deferral.
            check_zero_defense(
                state,
                events,
                &mut any_performed,
                &battlefield_snapshot,
                waiting,
            );
            if mid_resolution_entry_pauses_sba(state) {
                return (DepartureResume::Settled, performed || any_performed);
            }

            // CR 704.5p: If a battle or creature is attached to an object or player — or
            // any nonbattle, noncreature permanent that's neither an Aura, an Equipment,
            // nor a Fortification is — it becomes unattached and remains on the
            // battlefield. Runs AFTER the CR 704.5m Aura and CR 704.5n Equipment sweeps,
            // so a permanent those rules handle has already been resolved by its own rule.
            check_illegal_attachment_unattach(
                state,
                events,
                &mut any_performed,
                &battlefield_snapshot,
            );

            // CR 704.5x + CR 310.11: Battle with no (or illegal) protector —
            // controller chooses an appropriate protector; graveyard if none can be chosen.
            check_battle_protector(state, events, &mut any_performed, &battlefield_snapshot);
            if mid_resolution_entry_pauses_sba(state) {
                return (DepartureResume::Settled, performed || any_performed);
            }

            // CR 704.5u: If a creature isn't assigned to a sector, its
            // controller assigns it to one — opponents assign first. Last
            // prompting position: last-park-wins makes this the visible
            // prompt when co-pending with legend/battle prompts (M1 pins it).
            check_sector_assignment(
                state,
                events,
                &mut any_performed,
                &battlefield_snapshot,
                waiting,
            );
            if mid_resolution_entry_pauses_sba(state) {
                return (DepartureResume::Settled, performed || any_performed);
            }

            // CR 704.5s + CR 715.4: If a Saga has lore counters >= its final chapter number,
            // and no chapter ability has triggered but not yet left the stack, sacrifice it.
            check_saga_sacrifice(
                state,
                events,
                &mut any_performed,
                &battlefield_snapshot,
                waiting,
            );
            if mid_resolution_entry_pauses_sba(state) {
                return (DepartureResume::Settled, performed || any_performed);
            }

            // CR 704.5q: +1/+1 and -1/-1 counters on the same permanent cancel in pairs.
            check_counter_cancellation(state, events, &mut any_performed, &battlefield_snapshot);
        }

        // CR 704.5d: Tokens in zones other than the battlefield cease to exist.
        check_token_cease_to_exist(state, &mut any_performed);

        if has_battlefield_sbas {
            // Unstable Host/Augment: a standalone augment permanent on the
            // battlefield is put into its owner's graveyard.
            crate::game::augment::check_standalone_augment_permanents(
                state,
                events,
                &mut any_performed,
                &battlefield_snapshot,
            );
            if mid_resolution_entry_pauses_sba(state) {
                return (DepartureResume::Settled, performed || any_performed);
            }

            // CR 702.179a + CR 702.131b + CR 702.195a: a speed, once set, and both designations
            // last for the rest of the game, so a player holding all three needs no walk.
            if state.players.iter().any(|player| {
                player.speed.is_none()
                    || !state.city_blessing.contains(&player.id)
                    || !state.enduring_story.contains(&player.id)
            }) {
                let statuses = designation_statuses(state, &battlefield_snapshot);
                // CR 704.5aa: A player controlling Start your engines! gets speed 1 if they had none.
                check_start_your_engines(state, events, &mut any_performed, &statuses);
                // CR 702.131b: A player controlling an Ascend permanent with ten or more
                // permanents gets the city's blessing for the rest of the game.
                check_city_blessing(state, events, &mut any_performed, &statuses);
                // CR 702.195a: A player with a Storied permanent and three historic
                // permanents gets an enduring story for the rest of the game.
                check_enduring_story(
                    state,
                    events,
                    &mut any_performed,
                    &statuses,
                    &battlefield_snapshot,
                );
            }
        }

        // CR 704.5t: If a player's venture marker is on the bottommost room
        // and no room ability from that dungeon is on the stack, complete the dungeon.
        check_dungeon_completion(state, events, &mut any_performed);

        // CR 704.6f / CR 312.7: In a Planechase game, if a phenomenon is face up
        // in the command zone and none of its triggered abilities are on the
        // stack, its controller planeswalks. Gated on an active Planechase game.
        if state.planar_controller.is_some()
            && matches!(
                crate::game::planechase::check_phenomenon_planeswalk_sba(
                    state,
                    events,
                    &mut any_performed,
                    waiting,
                ),
                Some(crate::game::planechase::PlaneswalkResolution::Deferred)
            )
        {
            return (DepartureResume::Settled, performed || any_performed);
        }

        // CR 904.10 / CR 314.6: A face-up non-ongoing scheme with no scheme
        // triggered ability on the stack or waiting to be put on the stack is
        // abandoned (turned face down, put on the bottom of the scheme deck).
        // Gated on an Archenemy game.
        if state.archenemy.is_some() {
            crate::game::archenemy::check_scheme_abandon_sba(
                state,
                events,
                &mut any_performed,
                waiting,
            );
        }

        // CR 603.10a + CR 704.3: every SBA performed in this iteration is one
        // simultaneous event. Sub-checks (704.5f zero toughness vs 704.5g lethal
        // destroy, legend rule, etc.) each stamp their own subset, but a combat
        // trade can kill one creature via counters and another via damage in the
        // same pass — stamp the full battlefield-departure batch here so co-dying
        // observers (Rot Wolf, Blood Artist) still trigger for each other.
        if any_performed && events.len() > iteration_events_start {
            zones::stamp_simultaneous_from_slice(state, &mut events[iteration_events_start..]);
            crate::game::triggers::restamp_collected_occurrence_copies(
                state,
                &events[iteration_events_start..],
            );
        }

        if !any_performed {
            break;
        }
        performed = true;
    }
    (DepartureResume::Settled, performed)
}

/// CR 704.5aa + CR 702.179a: If a player controls a permanent with start your engines!
/// and has no speed, their speed becomes 1.
fn check_start_your_engines(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    statuses: &BTreeMap<PlayerId, DesignationStatus>,
) {
    let players_to_start: Vec<PlayerId> = state
        .players
        .iter()
        .filter(|player| player.speed.is_none())
        .filter(|player| designation_status(statuses, player.id).start_your_engines)
        .map(|player| player.id)
        .collect();

    for player_id in players_to_start {
        set_speed(state, player_id, Some(1), events);
        *any_performed = true;
    }
}

/// CR 702.131b: Ascend on a permanent means "Any time you control ten or more
/// permanents and you don't have the city's blessing, you get the city's blessing
/// for the rest of the game." CR 702.131d: Continuous effects are reapplied after
/// the grant, so we mark layers dirty so "as long as you have the city's blessing"
/// statics pick up the new designation on the next layer pass.
fn check_city_blessing(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    statuses: &BTreeMap<PlayerId, DesignationStatus>,
) {
    let players_to_bless: Vec<PlayerId> = state
        .players
        .iter()
        .map(|p| p.id)
        .filter(|pid| !state.city_blessing.contains(pid))
        .filter(|pid| {
            let status = designation_status(statuses, *pid);
            status.ascend && status.permanents >= 10
        })
        .collect();

    for player_id in players_to_bless {
        state.city_blessing.insert(player_id);
        crate::game::layers::mark_layers_full(state);
        events.push(GameEvent::CityBlessingGained { player_id });
        *any_performed = true;
    }
}

/// CR 702.195a: Storied grants an enduring story when its controller also controls
/// three or more artifacts, Sagas, and/or legendary permanents.
fn check_enduring_story(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    statuses: &BTreeMap<PlayerId, DesignationStatus>,
    battlefield_snapshot: &[ObjectId],
) {
    // CR 700.6: an object is historic if it has the legendary supertype, the artifact card type,
    // or the Saga subtype.
    let historic_filter =
        TargetFilter::Typed(TypedFilter::permanent().properties(vec![FilterProp::Historic]));
    let context = FilterContext::neutral();
    let players_to_designate: Vec<PlayerId> = state
        .players
        .iter()
        .map(|player| player.id)
        .filter(|player| !state.enduring_story.contains(player))
        .filter(|player| designation_status(statuses, *player).storied)
        .filter(|player| {
            battlefield_snapshot
                .iter()
                .filter(|id| {
                    live_battlefield_object(state, id).is_some_and(|obj| obj.controller == *player)
                        && matches_target_filter(state, **id, &historic_filter, &context)
                })
                .count()
                >= 3
        })
        .collect();

    for player_id in players_to_designate {
        state.enduring_story.insert(player_id);
        crate::game::layers::mark_layers_full(state);
        events.push(GameEvent::EnduringStoryGained { player_id });
        *any_performed = true;
    }
}

/// CR 702.131b + CR 702.131d: Eagerly re-evaluate the city's blessing for all
/// players outside the normal SBA loop. Called from `resolve_chain_body` after
/// a parent effect resolves and before a `HasCityBlessing`-gated sub-ability
/// condition is evaluated, so that a token or permanent created by the parent
/// effect (which may have pushed a player to 10+ permanents) is reflected in
/// `state.city_blessing` before the sub-ability gate fires.
pub(crate) fn apply_city_blessing_if_triggered(state: &mut GameState, events: &mut Vec<GameEvent>) {
    let mut any_performed = false;
    let battlefield = state.battlefield_phased_in_ids();
    let statuses = designation_statuses(state, &battlefield);
    check_city_blessing(state, events, &mut any_performed, &statuses);
    if any_performed {
        crate::game::layers::flush_layers(state);
    }
}

/// CR 702.195a + CR 702.195c: Eagerly re-evaluate enduring stories, reading the permanents
/// afresh so a blessing granted and flushed just before it is reflected.
pub(crate) fn apply_enduring_story_if_triggered(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) {
    let mut any_performed = false;
    let battlefield = state.battlefield_phased_in_ids();
    let statuses = designation_statuses(state, &battlefield);
    check_enduring_story(state, events, &mut any_performed, &statuses, &battlefield);
    if any_performed {
        crate::game::layers::flush_layers(state);
    }
}

/// CR 110.2: what the permanents one player controls give the designation checks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct DesignationStatus {
    permanents: usize,
    ascend: bool,
    storied: bool,
    start_your_engines: bool,
}

#[cfg(test)]
thread_local! {
    /// Calls of `designation_statuses` on this thread.
    static DESIGNATION_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// CR 110.2 + CR 702.26b: one pass over the snapshot's phased-in permanents, each credited to
/// its controller. Every battlefield object is a permanent (CR 110.1).
fn designation_statuses(
    state: &GameState,
    battlefield_snapshot: &[ObjectId],
) -> BTreeMap<PlayerId, DesignationStatus> {
    use crate::types::keywords::Keyword;
    #[cfg(test)]
    DESIGNATION_WALKS.with(|walks| walks.set(walks.get() + 1));
    battlefield_snapshot
        .iter()
        .filter_map(|id| live_battlefield_object(state, id))
        .fold(BTreeMap::new(), |mut statuses, obj| {
            let status: &mut DesignationStatus = statuses.entry(obj.controller).or_default();
            status.permanents += 1;
            status.ascend |= obj.has_keyword(&Keyword::Ascend);
            status.storied |= obj.has_keyword(&Keyword::Storied);
            status.start_your_engines |= obj.has_keyword(&Keyword::StartYourEngines);
            statuses
        })
}

/// A player who controls no permanent has the default status.
fn designation_status(
    statuses: &BTreeMap<PlayerId, DesignationStatus>,
    player: PlayerId,
) -> DesignationStatus {
    statuses.get(&player).copied().unwrap_or_default()
}

/// CR 104.3b + CR 810.8a: Check if a player has active CantLoseTheGame protection
/// from any permanent on the battlefield OR from a spell-applied transient
/// continuous effect (Everybody Lives!: "Players can't lose the game this turn.")
/// bound to this specific player. If so, SBAs that would cause that player to
/// lose the game are skipped.
///
/// Mirrors `player_has_protection_from_everything` in `static_abilities.rs`:
/// for transient effects scoped to players, we scan `transient_continuous_effects`
/// for entries pinned to this player via `SpecificPlayer { id }` whose
/// modifications grant `StaticMode::CantLoseTheGame`. The game-scope static
/// scan handles the printed-source path: battlefield permanents (Platinum
/// Angel and friends) plus command-zone emblems (CR 114.4: abilities of
/// emblems function in the command zone — Gideon of the Trials' emblem),
/// mirroring `player_has_cant_win` → `check_static_ability`'s CR 114.4 scope.
///
/// CR 810.8a: "If an effect says that a player can't lose the game, that
/// player's team can't lose the game" (Platinum Angel example: "Neither that
/// player nor their teammate can lose the game"). So in 2HG, this is true for
/// `player_id` if EITHER `player_id` itself or their teammate has the grant —
/// mirrors the `player_has_cant_gain_life` / `player_has_cant_lose_life`
/// teammate fold in `static_abilities.rs` (CR 810.9g/810.9h siblings).
///
/// Public so the live loop-shortcut firewall
/// (`analysis::loop_check::live_mandatory_loop_winner`, CR 101.2) and the AI can reuse the same
/// SBA-layer predicate rather than re-deriving the can't-lose check.
pub fn player_has_cant_lose(state: &GameState, player_id: PlayerId) -> bool {
    team_loss_static_active_for(state, player_id, &StaticMode::CantLoseTheGame)
}

/// CR 704.5a + CR 704.6a: Does having 0 or less life leave `player_id` in the
/// game? True under "can't lose the game" (CR 101.2) and under the narrower
/// "don't lose the game for having 0 or less life" (Phyrexian Unlife), which
/// leaves every other loss in place.
///
/// CR 810.8a: a team that shares a life total loses as a team, so a teammate's
/// exemption covers both players.
///
/// Public so AI and forecast code asks this instead of [`player_has_cant_lose`]
/// when the question is whether life loss kills the player.
pub fn player_survives_zero_life(state: &GameState, player_id: PlayerId) -> bool {
    player_has_cant_lose(state, player_id)
        || team_loss_static_active_for(state, player_id, &ZERO_LIFE_EXEMPTION)
}

/// CR 810.8a: [`loss_static_active_for`] for `player_id` or, where life is
/// shared, a teammate.
fn team_loss_static_active_for(state: &GameState, player_id: PlayerId, mode: &StaticMode) -> bool {
    loss_static_active_for(state, player_id, mode)
        || (super::topology::has_shared_life(state, player_id)
            && super::players::teammates(state, player_id)
                .into_iter()
                .any(|teammate| loss_static_active_for(state, teammate, mode)))
}

/// Single-player check underlying the player-loss predicates: does `player_id`
/// itself (battlefield permanent, command-zone emblem, or spell-applied
/// transient effect) have an active grant of exactly `mode`? Does NOT fold in
/// teammates — callers needing the CR 810.8a team-wide answer must go through
/// [`team_loss_static_active_for`].
fn loss_static_active_for(state: &GameState, player_id: PlayerId, mode: &StaticMode) -> bool {
    // CR 604.1: O(1) presence gate on the printed-static authority only (the
    // index is built over `game_functioning_statics`, so it has identical
    // battlefield + command-zone scoping). The transient-continuous-effect path
    // below is a separate authority the index does NOT fold, so gate the
    // `.any()` with a short-circuit conjunction rather than an early return.
    // CR 114.4: `game_active_statics` includes command-zone emblems, so an
    // emblem's "you can't lose the game" (Gideon of the Trials) is honored.
    let from_permanent = static_kind_present(state, mode.kind()) && {
        crate::game::perf_counters::record_static_full_scan();
        super::functioning_abilities::game_active_statics(state).any(|(obj, def)| {
            def.mode == *mode && static_affects_player(obj.controller, &def.affected, player_id)
        })
    };
    from_permanent
        || super::static_abilities::transient_grants_static_mode_to_player(state, player_id, mode)
}

/// CR 704.5a/704.5b/704.5c/704.6c: Whether a player-loss SBA would currently
/// eliminate a living player, or one of the named actors when an actor slice
/// is present. The check shares the loss reasons and CR 810.8a departure
/// membership with the SBA loop without applying unrelated SBAs.
/// This reads the current state only: the seat may recover before state-based
/// actions are next checked (CR 704.3). Public so the AI can read it.
pub fn has_pending_player_loss_sba(state: &GameState, actors: Option<&[PlayerId]>) -> bool {
    let losses = player_losses(state);
    match actors {
        None => !losses.is_empty(),
        Some(actors) => losses
            .into_keys()
            .flat_map(|root| super::elimination::living_loss_departure_seats(state, root))
            .any(|seat| actors.contains(&seat)),
    }
}

/// Check if a static ability from `source_controller` with the given `affected` filter
/// applies to `player_id`.
fn static_affects_player(
    source_controller: PlayerId,
    affected: &Option<TargetFilter>,
    player_id: PlayerId,
) -> bool {
    match affected {
        Some(TargetFilter::Typed(TypedFilter { controller, .. })) => match controller {
            Some(ControllerRef::You) => source_controller == player_id,
            Some(ControllerRef::Opponent) => source_controller != player_id,
            // CR 109.4: TargetPlayer has no meaning for static-ability scoping
            // against a player. Fail closed.
            Some(ControllerRef::ScopedPlayer) => false,
            // CR 109.4: TargetOpponent fails closed identically to TargetPlayer here.
            Some(
                ControllerRef::TargetPlayer
                | ControllerRef::TargetOpponent
                | ControllerRef::DeclaredPlayer { .. },
            ) => false,
            Some(ControllerRef::ParentTargetController) => false,
            // Engine constraint: this reference resolves only inside a trigger
            // event window, which a state-based-action check does not have.
            // Fail closed, mirroring the parent-target refs above.
            Some(ControllerRef::EventTargetController) => false,
            Some(ControllerRef::ParentTargetOwner) => false,
            Some(ControllerRef::DefendingPlayer { .. }) => false,
            // CR 613.1: chosen-player scope has no meaning here. Fail closed.
            Some(ControllerRef::SourceChosenPlayer) => false,
            // CR 109.4: Chosen-player scope has no resolution context here.
            // Fail closed.
            Some(ControllerRef::ChosenPlayer { .. }) => false,
            // CR 603.2 + CR 109.4: Triggering-player scope has no event
            // context for static-ability scoping. Fail closed.
            Some(ControllerRef::TriggeringPlayer) => false,
            // CR 303.4b: Enchanted-player scope has no SBA context. Fail closed.
            Some(ControllerRef::EnchantedPlayer) => false,
            // CR 102.1: this matcher has no `GameState` to read
            // `active_player` from. Fail closed (mirrors the siblings above).
            Some(ControllerRef::ActivePlayer) => false,
            // CR 109.4 + CR 611.2: a snapshotted id IS resolvable here.
            Some(ControllerRef::SpecificPlayer { id }) => *id == player_id,
            None => true,
        },
        Some(TargetFilter::Player) => true,
        Some(TargetFilter::Any) => true,
        None => true,
        _ => false,
    }
}

/// CR 704.3 + CR 704.5a-c + CR 704.6c: every player a player-loss SBA of this
/// check removes, with every condition it meets.
fn player_losses(state: &GameState) -> BTreeMap<PlayerId, BTreeSet<LossReason>> {
    let mut losses: BTreeMap<PlayerId, BTreeSet<LossReason>> = BTreeMap::new();
    for (losers, reason) in [
        (collect_life_losers(state), LossReason::LifeTotal),
        (
            collect_draw_from_empty_losers(state),
            LossReason::DrewFromEmptyLibrary,
        ),
        (collect_poison_losers(state), LossReason::Poison),
        (
            collect_commander_damage_losers(state),
            LossReason::CommanderDamage,
        ),
    ] {
        for loser in losers {
            losses.entry(loser).or_default().insert(reason);
        }
    }
    losses
}

/// CR 704.5a + CR 810.8c: A player (or, in a team-based format, a team) with 0
/// or less life loses the game. Pure collector — the SBA driver batches all
/// loss conditions into a single simultaneous event (CR 704.3) so simultaneous
/// deaths can resolve to a draw (CR 104.4a).
///
/// CR 810.9a: "If a cost or effect needs to know the value of an individual
/// player's life total, that cost or effect uses the team's life total
/// instead" — the loss threshold is checked against `team_life_total`, which
/// degenerates to `Player::life` in non-team formats.
///
/// CR 104.3b: Skip players who survive having 0 or less life
/// ([`player_survives_zero_life`]).
///
/// Player-phasing exclusion: a phased-out player can't lose the game from
/// 0-or-less life — they're treated as though they don't exist for SBA
/// purposes (mirrors CR 702.26b for permanents, applied to players).
fn collect_life_losers(state: &GameState) -> Vec<PlayerId> {
    state
        .players
        .iter()
        .filter(|p| !p.is_eliminated && !p.is_phased_out())
        // Horde Magic (casual variant): the Horde seat has no life total, so it
        // is never a CR 704.5a "0 or less life" loser. Belt-and-suspenders with
        // the life-loss→mill redirect (its life never drops), but this makes
        // "no life total" a hard guarantee independent of the redirect.
        .filter(|p| {
            super::players::has_life_loss_total(state, p.id)
                && super::players::LossPool::life_reached(state, p.id)
        })
        .filter(|p| !player_survives_zero_life(state, p.id))
        .map(|p| p.id)
        .collect()
}

/// CR 704.5b: A player who attempted to draw from an empty library loses the
/// game. Pure collector (see `collect_life_losers`).
///
/// "Don't lose the game for drawing from an empty library" (Mine, Mine, Mine!)
/// does not extend to a teammate: the condition is about one player's draw, not
/// a shared total.
fn collect_draw_from_empty_losers(state: &GameState) -> Vec<PlayerId> {
    state
        .players
        .iter()
        .filter(|p| !p.is_eliminated && p.drew_from_empty_library)
        .filter(|p| {
            !player_has_cant_lose(state, p.id)
                && !loss_static_active_for(state, p.id, &EMPTY_LIBRARY_DRAW_EXEMPTION)
        })
        .map(|p| p.id)
        .collect()
}

/// CR 704.5c + CR 704.6b / CR 810.8d + CR 904.13c: A player with the format's
/// individual threshold (ten by default) or more poison counters loses the
/// game; where poison is shared, a team with fifteen or more shared poison
/// counters loses instead (CR 810.10/810.10a: poison counters are shared by
/// the team and checked via `team_poison_total`). Pure collector (see
/// `collect_life_losers`).
fn collect_poison_losers(state: &GameState) -> Vec<PlayerId> {
    state
        .players
        .iter()
        .filter(|p| !p.is_eliminated)
        .filter(|p| {
            super::players::LossPool::poison(state, p.id).is_some_and(|pool| pool.reached())
        })
        .filter(|p| !player_has_cant_lose(state, p.id))
        .map(|p| p.id)
        .collect()
}

/// CR 903.9a: If a commander is in a graveyard or exile (and was put there
/// since the last SBA check), its owner may put it into the command zone.
/// CR 903.9b: Hand and library returns are handled before delivery by the
/// replacement pipeline, not by this SBA check.
/// CR 903.9c: Also handles merged/melded permanents — after
/// `merge::split_merged_permanent_on_leave` places each absorbed component
/// in a graveyard or exile with `is_commander` intact, the next SBA pass finds
/// the commander component here and presents the same choice as for a
/// standalone commander.
///
/// Pauses the SBA loop by setting `WaitingFor::CommanderZoneChoice` so the
/// player can accept (move to command zone) or decline (leave in place).
fn check_commander_zone_return(state: &mut GameState) {
    if !state.format_config.command_zone {
        return;
    }

    if let Some((commander_id, owner, current_zone)) =
        super::commander::commander_eligible_for_zone_return(state)
    {
        state.set_waiting_for(WaitingFor::CommanderZoneChoice {
            player: owner,
            commander_id,
            current_zone,
        });
    }
}

/// CR 704.6c + CR 903.10a: every commander that has dealt a player enough combat
/// damage to lose to it. None in a format without that loss condition.
pub(super) fn commander_damage_at_limit(
    state: &GameState,
) -> impl Iterator<Item = &CommanderDamageEntry> {
    let limit = state
        .format_config
        .commander_damage_threshold
        .map(u32::from);
    state
        .commander_damage
        .iter()
        .filter(move |entry| limit.is_some_and(|limit| entry.damage >= limit))
}

/// CR 704.6c: A player dealt 21+ combat damage by the same commander loses.
/// Pure collector (see `collect_life_losers`).
fn collect_commander_damage_losers(state: &GameState) -> Vec<PlayerId> {
    // CR 104.3b: Skip players protected by CantLoseTheGame.
    commander_damage_at_limit(state)
        .map(|entry| entry.player)
        .filter(|pid| !state.eliminated_players.contains(pid))
        .filter(|pid| !player_has_cant_lose(state, *pid))
        .collect()
}

/// CR 704.5 + CR 614.6: Move an SBA-departing permanent (zero toughness / zero
/// loyalty / zero defense / legend-rule loser / unattached aura) from the
/// battlefield to its owner's graveyard THROUGH the zone-change pipeline so
/// `Moved` redirects ("if a card would be put into a graveyard from anywhere,
/// exile it instead" — Rest in Peace / Leyline of the Void class) are consulted.
/// These are "leaves the battlefield" / "dies" events (CR 603.6c + CR 700.4),
/// so the redirect must apply — a bare `zones::move_to_zone` skipped that
/// consult.
///
/// Returns `true` when a CR 616.1 ordering choice (or, defensively, an
/// as-enters choice) surfaced and parked `state.waiting_for`; the caller MUST
/// bail (return) before stamping co-departure so the parked prompt is not
/// clobbered — mirroring the `check_lethal_damage` regeneration-pause arm. The
/// CR 704.3 fixpoint re-runs after the choice resolves and re-derives any
/// undelivered SBA deaths, so bailing strands nothing.
///
/// `StateBasedAction` is a full-pipeline (non-exempt) cause and carries no
/// source, so the departing object anchors its own CR 400.7 attribution
/// (matching the pre-pipeline raw move, which recorded no source).
#[must_use]
pub(crate) fn move_to_graveyard_via_pipeline(
    state: &mut GameState,
    id: crate::types::identifiers::ObjectId,
    events: &mut Vec<GameEvent>,
) -> bool {
    let req = ZoneMoveRequest::state_based_action(id, Zone::Graveyard);
    matches!(
        zone_pipeline::move_object(state, req, events),
        ZoneMoveResult::NeedsChoice(_) | ZoneMoveResult::NeedsAuraAttachmentChoice
    )
}

/// CR 704.5f-h: Creature-death SBAs share a batch, while preserving whether
/// each creature is put into a graveyard or destroyed.
#[derive(Clone, Copy)]
pub(crate) enum CreatureDeathSba {
    ZeroToughness(ObjectId),
    Destroy(ObjectId),
}

impl CreatureDeathSba {
    pub(crate) fn object_id(self) -> ObjectId {
        match self {
            Self::ZeroToughness(id) | Self::Destroy(id) => id,
        }
    }

    fn is_destroy(self) -> bool {
        matches!(self, Self::Destroy(_))
    }
}

fn check_creature_deaths(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
) {
    let mut to_die: Vec<_> = battlefield_snapshot
        .iter()
        .copied()
        .filter(|id| {
            live_battlefield_object(state, id).is_some_and(|obj| {
                // CR 704.5f: a creature with toughness 0 or less is put into its owner's graveyard.
                obj.card_types.core_types.contains(&CoreType::Creature)
                    && obj.toughness(Reader::Rule).is_some_and(|t| t <= 0)
            })
        })
        .map(CreatureDeathSba::ZeroToughness)
        .collect();
    let lethal = lethal_damage_candidates(state, battlefield_snapshot);
    // CR 704.5h: this check consumes every deathtouch record but a lethal candidate's, which its
    // destruction ends, so a check paused on a replacement choice resumes with the candidates it
    // had not reached.
    for id in battlefield_snapshot
        .iter()
        .filter(|id| !lethal.contains(id))
    {
        if state
            .objects
            .get(id)
            .is_some_and(|obj| obj.dealt_deathtouch_damage)
        {
            crate::game::object_state::resolve_and_apply_object_edit(
                state,
                *id,
                crate::types::resolved_commands::ResolvedObjectStatus::DealtDeathtouchDamage,
                false,
            )
            .expect("a present object accepts its deathtouch clear");
        }
    }
    to_die.extend(lethal.into_iter().map(CreatureDeathSba::Destroy));

    perform_creature_deaths(state, events, any_performed, &to_die);
}

/// CR 704.5g / CR 704.5h: A creature with lethal damage (or deathtouch damage) is destroyed.
/// CR 702.26b: Phased-out permanents are treated as though they don't exist.
fn lethal_damage_candidates(state: &GameState, battlefield_snapshot: &[ObjectId]) -> Vec<ObjectId> {
    battlefield_snapshot
        .iter()
        .copied()
        .filter(|id| {
            live_battlefield_object(state, id).is_some_and(|obj| {
                obj.card_types.core_types.contains(&CoreType::Creature)
                    // CR 704.5g + CR 704.5h + CR 702.12b: the lethal-damage authority, on the
                    // live battlefield. Lethal damage may be measured against power (CR 613.11);
                    // the toughness > 0 precondition stays toughness-based. Deathtouch damage was
                    // dealt marked (CR 120.3e) or as -1/-1 counters (CR 120.3d).
                    && crate::game::lethal_damage::is_destroyed_by_lethal_damage(
                        state,
                        obj,
                        obj.damage_marked(Reader::Rule),
                        obj.dealt_deathtouch_damage,
                        &[],
                    )
            })
        })
        .collect()
}

#[cfg(test)]
fn check_lethal_damage(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
) {
    let to_die: Vec<_> = lethal_damage_candidates(state, battlefield_snapshot)
        .into_iter()
        .map(CreatureDeathSba::Destroy)
        .collect();
    if to_die.is_empty() {
        return;
    }
    perform_creature_deaths(state, events, any_performed, &to_die);
}

/// CR 704.3 + CR 704.5f-h + CR 616.1: destruction includes outer and inner
/// pause sources, while zero toughness is only a zone move.
fn sba_death_may_pause(state: &GameState, death: CreatureDeathSba) -> bool {
    match death {
        CreatureDeathSba::Destroy(id) => replacement::destruction_may_pause(state, id, None, false),
        CreatureDeathSba::ZeroToughness(id) => {
            replacement::zone_move_may_pause(state, id, Zone::Graveyard)
        }
    }
}

/// CR 704.5g + CR 704.5h: lethal damage causes source-free destruction
/// that can be replaced by regeneration.
fn lethal_destruction_event(object_id: ObjectId) -> ProposedEvent {
    ProposedEvent::Destroy {
        object_id,
        source: None,
        cant_regenerate: false,
        applied: HashSet::new(),
    }
}

/// CR 702.89a: consult virtual replacements such as umbra armor even
/// when the indexed Destroy bucket is empty.
pub(crate) fn lethal_destruction_replaced(state: &GameState, object_id: ObjectId) -> bool {
    !replacement::find_applicable_replacements(
        state,
        &lethal_destruction_event(object_id),
        replacement::replacement_registry(),
    )
    .is_empty()
}

fn perform_creature_deaths(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    to_die: &[CreatureDeathSba],
) {
    if to_die.is_empty() {
        return;
    }
    // CR 704.3 + CR 614.6: zero-toughness and lethal-damage SBAs are
    // simultaneous. Consult every graveyard move (and, for lethal damage, its
    // destruction) while the complete co-dying set is still present, then
    // deliver the approved moves. A static die-exile replacement on a creature
    // that is itself dying (Etching of Kumano) must still be able to replace
    // the other creature's death.
    //
    // A replacement consult is not pure: applying an earlier one-shot can mark
    // it consumed before a later object surfaces a CR 616.1 ordering choice.
    // Retain a transaction snapshot; a pause rolls back state AND events
    // before staging the complete population, including consumed one-shots.
    let co_dying_replacement_source = to_die.iter().any(|death| {
        state
            .objects
            .get(&death.object_id())
            .is_some_and(|obj| !obj.replacement_definitions.is_empty())
    });
    let mut requires_staging = false;
    if to_die.len() > 1
        && co_dying_replacement_source
        && !state.has_post_replacement_drain()
        && to_die.iter().all(|death| {
            state
                .objects
                .get(&death.object_id())
                .is_some_and(|object| object.merged_components.is_empty())
        })
    {
        let snapshot = state.clone();
        let events_start = events.len();
        let mut deliveries: Vec<(ObjectId, Option<ObjectId>, Option<ApprovedZoneChange>, bool)> =
            Vec::with_capacity(to_die.len());
        let mut paused = false;
        let outer_destructions = state.replacement_destructions.replace(Box::default());

        for &death in to_die {
            if state.pending_replacement.is_some() {
                paused = true;
                break;
            }
            let id = death.object_id();
            if !death.is_destroy() {
                let proposed =
                    ProposedEvent::zone_change(id, Zone::Battlefield, Zone::Graveyard, None);
                match replacement::replace_event(state, proposed, events) {
                    ReplacementResult::Execute(zone_event) => {
                        let approved =
                            ApprovedZoneChange::approve_post_replacement(zone_event).ok();
                        deliveries.push((id, None, approved, false));
                    }
                    ReplacementResult::Prevented => deliveries.push((id, None, None, false)),
                    ReplacementResult::NeedsChoice(_) => {
                        paused = true;
                        break;
                    }
                }
                *any_performed = true;
                continue;
            }

            let proposed = lethal_destruction_event(id);

            match replacement::replace_event(state, proposed, events) {
                ReplacementResult::Execute(ProposedEvent::Destroy {
                    object_id,
                    source,
                    applied,
                    ..
                }) => {
                    let mut zone_proposed = ProposedEvent::zone_change(
                        object_id,
                        Zone::Battlefield,
                        Zone::Graveyard,
                        source,
                    );
                    // CR 614.5: the modified move inherits spent outer keys.
                    zone_proposed.applied_set_mut().extend(applied);
                    match replacement::replace_event(state, zone_proposed, events) {
                        ReplacementResult::Execute(zone_event) => {
                            let approved =
                                ApprovedZoneChange::approve_post_replacement(zone_event).ok();
                            deliveries.push((object_id, source, approved, true));
                        }
                        ReplacementResult::Prevented => {
                            deliveries.push((object_id, source, None, true));
                        }
                        ReplacementResult::NeedsChoice(_) => {
                            paused = true;
                            break;
                        }
                    }
                    *any_performed = true;
                }
                ReplacementResult::Execute(_) | ReplacementResult::Prevented => {
                    *any_performed = true;
                }
                ReplacementResult::NeedsChoice(_) => {
                    paused = true;
                    break;
                }
            }
        }
        let destructions =
            std::mem::replace(&mut state.replacement_destructions, outer_destructions)
                .expect("co-dying consult owns output");
        requires_staging = !destructions.pending.is_empty();
        paused |= state.has_post_replacement_drain()
            || state.pending_replacement.is_some()
            || requires_staging;

        if !paused {
            let mut performed_ids = Vec::with_capacity(deliveries.len());
            for (object_id, source, approved, destroyed) in deliveries {
                if let Some(approved) = approved {
                    let ctx = DeliveryCtx {
                        source_id: source,
                        exile_links: ExileLinkSpec::default(),
                        drain: crate::types::game_state::PostReplacementDrainOwner::DeliveryTail,
                    };
                    if let ZoneDeliveryResult::NeedsChoice(_) =
                        zone_pipeline::deliver(state, approved, ctx, events)
                    {
                        return;
                    }
                    if state
                        .objects
                        .get(&object_id)
                        .is_some_and(|obj| obj.zone == Zone::Battlefield)
                    {
                        super::effects::remove_all_damage::heal_marked_damage(state, object_id);
                    }
                }
                if destroyed {
                    // CR 704.5g / CR 704.5h: a state-based destruction has no destroying source.
                    events.push(GameEvent::creature_destroyed(state, object_id, None));
                }
                performed_ids.push(object_id);
            }
            stamp_sba_departures(state, events, &performed_ids);
            return;
        }

        *state = snapshot;
        events.truncate(events_start);
    }

    // CR 704.3 + CR 616.1: retain the entire mixed population before a pause.
    if requires_staging
        || to_die
            .iter()
            .copied()
            .any(|death| sba_death_may_pause(state, death))
    {
        let ids: Vec<_> = to_die.iter().map(|death| death.object_id()).collect();
        let group = crate::game::triggers::allocate_logical_zone_change_group(
            state,
            &ZoneChangeAnnouncement::all(&ids, Zone::Graveyard),
        );
        zone_pipeline::admit_staged_state_based_deaths(state, to_die, group, events);
        *any_performed = true;
        return;
    }
    // Scalar path: a death no replacement can pause needs no retained batch owner.
    // CR 701.19a: each death still goes through the replacement pipeline, so a
    // regeneration shield can intercept its destruction.
    let mut performed_ids = Vec::new();
    for &death in to_die {
        let id = death.object_id();
        if live_battlefield_object(state, &id).is_none() {
            continue;
        }
        if !death.is_destroy() {
            if move_to_graveyard_via_pipeline(state, id, events) {
                return;
            }
            performed_ids.push(id);
            *any_performed = true;
            continue;
        }
        let proposed = lethal_destruction_event(id);

        match replacement::replace_event(state, proposed, events) {
            ReplacementResult::Execute(event) => {
                if let ProposedEvent::Destroy {
                    object_id,
                    source,
                    applied,
                    ..
                } = event
                {
                    let mut zone_proposed = ProposedEvent::zone_change(
                        object_id,
                        Zone::Battlefield,
                        Zone::Graveyard,
                        source,
                    );
                    // CR 614.5: the modified move inherits spent outer keys.
                    zone_proposed.applied_set_mut().extend(applied);
                    match replacement::replace_event(state, zone_proposed, events) {
                        ReplacementResult::Execute(zone_event) => {
                            // CR 704.5g + CR 614.6: the inner ZoneChange already
                            // cleared the replacement consult — seal it as a proof
                            // token and deliver through the single pipeline tail so
                            // a lethal-damage death redirected to the battlefield
                            // (Rest in Peace / "would die -> return" class) gets the
                            // full enter-tapped / enter-with-counters / ETB-counter
                            // delivery treatment instead of a bare move.
                            if let Ok(approved) =
                                ApprovedZoneChange::approve_post_replacement(zone_event)
                            {
                                let ctx = DeliveryCtx {
                                    source_id: source,
                                    exile_links: ExileLinkSpec::default(),
                                    drain: crate::types::game_state::PostReplacementDrainOwner::DeliveryTail,
                                };
                                // CR 704.3: completing all SBAs may require a
                                // replacement choice surfaced by the delivery tail
                                // (e.g. CR 614.12a Devour as-enters). Pause exactly
                                // as the regeneration NeedsChoice arm below does;
                                // `state.waiting_for` is already set by the tail.
                                if let ZoneDeliveryResult::NeedsChoice(_) =
                                    zone_pipeline::deliver(state, approved, ctx, events)
                                {
                                    return;
                                }
                                // Degenerate-self-redirect guard: a Moved replacement
                                // that lands the dying creature back on the
                                // battlefield delivers a Battlefield->Battlefield
                                // ZoneChange, which `zones::move_to_zone`'s CR 603.2g
                                // no-op guard rejects — `reset_for_battlefield_entry`
                                // never runs, so the lethal `damage_marked` survives
                                // and the next SBA fixpoint pass re-derives the same
                                // destruction and re-fires the one-shot replacement
                                // every iteration (counter / event stacking, capped
                                // at MAX_SBA_ITERATIONS). Scrub only the marked
                                // damage so the fixpoint terminates: a "remains on
                                // the battlefield instead of dying" effect is
                                // regeneration-shaped — CR 701.19a/b replaces
                                // destruction with "remove all damage marked on it"
                                // while the permanent STAYS the same object — so the
                                // damage scrub matches that semantics. This is NOT a
                                // CR 400.7 new-object re-entry and deliberately does
                                // not claim to be one.
                                //
                                // TODO(zone-pipeline C0b): no card currently parses
                                // to a would-die->battlefield Moved redirect (the
                                // parser builds die->exile / shuffle-back redirects;
                                // Persist/Undying are dies-triggers), so the rest of
                                // the entry state is knowingly left stale here:
                                // incarnation epoch (CR 400.7), summoning sickness
                                // (CR 302.6), counters, entered_battlefield_turn —
                                // while the delivery tail above DOES re-apply
                                // CR 614.1c entry counters. If a real battlefield-
                                // redirect card class appears, decide whether it is
                                // regeneration-shaped (stays the same object;
                                // suppress the CR 614.1c tail re-application) or a
                                // true leave-and-re-enter (run the full battlefield-
                                // entry reset instead of this scrub).
                                if state
                                    .objects
                                    .get(&object_id)
                                    .is_some_and(|obj| obj.zone == Zone::Battlefield)
                                {
                                    super::effects::remove_all_damage::heal_marked_damage(
                                        state, object_id,
                                    );
                                }
                            }
                        }
                        ReplacementResult::Prevented => {}
                        ReplacementResult::NeedsChoice(player) => {
                            state.set_waiting_for(replacement::replacement_choice_waiting_for(
                                player, state,
                            ));
                            return;
                        }
                    }
                    // CR 704.5g / CR 704.5h: a state-based destruction has no destroying source.
                    events.push(GameEvent::creature_destroyed(state, object_id, None));
                    performed_ids.push(object_id);
                }
                *any_performed = true;
            }
            ReplacementResult::Prevented => {
                // CR 701.19a: Regeneration prevented destruction — still counts as SBA performed.
                *any_performed = true;
            }
            ReplacementResult::NeedsChoice(player) => {
                state.set_waiting_for(replacement::replacement_choice_waiting_for(player, state));
                return;
            }
        }
    }
    // CR 603.10a + CR 704.3: creatures that leave in this SBA check die
    // simultaneously as a single event — record the group so
    // co-departing dies/LTB observers (Blood Artist) observe each other.
    // CR 701.19a/b: a creature whose destruction was Prevented (regeneration)
    // stays on the battlefield, so `departed_subset` excludes it from the group.
    stamp_sba_departures(state, events, &performed_ids);
}

/// CR 603.2c + CR 704.3: the simultaneous-departure stamp changes the
/// event's payload without creating a second occurrence. Stamp exact claims
/// from the deliveries along with their events.
pub(crate) fn stamp_sba_departures(
    state: &mut GameState,
    events: &mut [GameEvent],
    performed: &[ObjectId],
) {
    let departed = zones::departed_subset(state, performed);
    if departed.len() < 2 {
        return;
    }
    for claim in &mut state.consumed_before_priority_trigger_events {
        if events
            .iter()
            .filter(|event| **event == claim.event)
            .nth(claim.occurrence)
            .is_some()
        {
            zones::mark_simultaneous_departures(std::slice::from_mut(&mut claim.event), &departed);
        }
    }
    zones::mark_simultaneous_departures(events, &departed);
    crate::game::triggers::restamp_collected_occurrence_copies(state, events);
}

/// CR 704.5i / CR 704.5j: exact-action presence gate for one rule-modification
/// SBA exemption. Every exemption shares `StaticModeKind::RuleModExemption`, so
/// the O(1) `StaticModePresence` kind cache is only the first half of the static
/// gate: `any_functioning_static_mode` checks that a functioning static (CR
/// 604.1) with the exact action exists. The transient clause stays outside the
/// kind gate so transient-only exemptions (Hall of Echoes, CR 611.2c) still
/// reach per-object liveness.
#[derive(Debug, Clone, Copy)]
struct RuleModExemptionGate {
    static_carriers_present: bool,
    transient_effects_present: bool,
}

impl RuleModExemptionGate {
    fn detect(state: &GameState, mode: &StaticMode) -> Self {
        Self {
            static_carriers_present: static_kind_present(state, mode.kind())
                && any_functioning_static_mode(state, |m| m == mode),
            transient_effects_present: super::static_abilities::transient_object_rule_effects(
                state, mode,
            )
            .next()
            .is_some(),
        }
    }

    fn is_present(self) -> bool {
        self.static_carriers_present || self.transient_effects_present
    }
}

/// CR 704.5j: A legendary permanent is exempt from the legend rule while a
/// functioning static (Mirror Box, Cadric, Soul Kindler) or a live rule effect
/// (Hall of Echoes) exempts it. The affected filter is evaluated per permanent
/// relative to the source's controller (CR 109.5).
///
/// This is the public live per-object authority (evaluated on every call); the
/// SBA check freezes its per-check answer at check start in
/// [`RuleModExemptionSnapshot`] per CR 704.3. It is public so rules-aware
/// consumers (e.g. the AI's anti-self-harm policy) can ask the same
/// per-permanent question without duplicating the exemption logic. Callers that
/// reason about a prospective duplicate should evaluate the already-controlled
/// same-name permanents the same way the SBA filters them before grouping.
pub fn legend_rule_exempt(
    state: &GameState,
    permanent_id: crate::types::identifiers::ObjectId,
) -> bool {
    let gate = legend_rule_exemption_gate(state);
    if !gate.is_present() {
        return false;
    }
    object_rule_exempt_with_gate(state, permanent_id, &LEGEND_RULE_EXEMPTION, gate)
}

/// CR 704.3: state-based actions are performed simultaneously from the
/// check-start state, and the check is repeated. A rule-modification SBA
/// exemption (CR 704.5i zero loyalty, CR 704.5j legend rule) is therefore
/// decided once at the start of each SBA check — before boss-stage clear,
/// player-loss elimination, or any battlefield-mutating SBA (creature deaths)
/// can remove its source — and that answer is frozen for the rest of the check.
///
/// Captured live per candidate from the check-start battlefield snapshot, then
/// discarded and recomputed for the next check's check-start state. It lives
/// only in the check iteration body: never stored in `GameState` and never
/// persisted. Each action's exact-action gate is checked once per non-empty
/// check. A functioning static's carriers for that exact action are resolved
/// once per check with `functioning_static_carriers` (CR 604.1) and each
/// candidate is tested with `carrier_static_applies`; live rule effects (CR
/// 611.2c) are evaluated separately with `transient_object_rule_applies`. An
/// absent (or wrong-action) static and a zero-subject action keep the old
/// per-consumer cost.
#[derive(Debug, Default)]
struct RuleModExemptionSnapshot {
    exempt: HashMap<RuleModExemptionAction, HashSet<ObjectId>>,
}

impl RuleModExemptionSnapshot {
    /// CR 704.3: capture this check's rule-modification exemption sets from
    /// `battlefield_snapshot` (the check-start phased-in battlefield).
    fn capture(state: &GameState, battlefield_snapshot: &[ObjectId]) -> Self {
        let mut snapshot = Self::default();
        // CR 704.5j: this is the once-per-check legend-rule mode gate scan.
        let legend_gate = legend_rule_exemption_gate(state);
        if legend_gate.is_present() {
            snapshot.capture_action(
                state,
                battlefield_snapshot,
                RuleModExemptionAction::LegendRule,
                legend_gate,
            );
        }
        // CR 704.5i: zero-loyalty action gate (no perf counter).
        let zero_gate = RuleModExemptionGate::detect(state, &ZERO_LOYALTY_EXEMPTION);
        if zero_gate.is_present() {
            snapshot.capture_action(
                state,
                battlefield_snapshot,
                RuleModExemptionAction::ZeroLoyalty,
                zero_gate,
            );
        }
        snapshot
    }

    fn capture_action(
        &mut self,
        state: &GameState,
        battlefield_snapshot: &[ObjectId],
        action: RuleModExemptionAction,
        gate: RuleModExemptionGate,
    ) {
        let mode = StaticMode::RuleModExemption { action };
        let subjects: Vec<ObjectId> = battlefield_snapshot
            .iter()
            .copied()
            .filter(|id| {
                live_battlefield_object(state, id)
                    .is_some_and(|obj| rule_mod_exemption_subject(action, obj))
            })
            .collect();
        if subjects.is_empty() {
            return;
        }
        // CR 604.1: static abilities are always on. Resolve the carriers of
        // this exact action once for the whole check, then test each candidate
        // against them; `functioning_static_carriers` records one full scan
        // when a functioning static of this exact action exists.
        let carriers = if gate.static_carriers_present {
            super::static_abilities::functioning_static_carriers(state, &mode)
        } else {
            Vec::new()
        };
        // CR 704.3: freeze this check's exemption membership. CR 611.2c: a
        // transient rule effect reads the live candidate population.
        let exempt: HashSet<ObjectId> = subjects
            .into_iter()
            .filter(|&id| {
                carriers.iter().any(|&carrier| {
                    super::static_abilities::carrier_static_applies(
                        state,
                        carrier,
                        &mode,
                        &super::static_abilities::StaticCheckContext {
                            target_id: Some(id),
                            ..Default::default()
                        },
                    )
                }) || (gate.transient_effects_present
                    && super::static_abilities::transient_object_rule_applies(state, id, &mode))
            })
            .collect();
        if !exempt.is_empty() {
            self.exempt.insert(action, exempt);
        }
    }

    fn is_exempt(&self, action: RuleModExemptionAction, id: ObjectId) -> bool {
        self.exempt
            .get(&action)
            .is_some_and(|ids| ids.contains(&id))
    }
}

/// CR 704.5i / CR 704.5j: the candidate object class each rule-modification
/// SBA exemption action governs. Exhaustive so a new action must state its
/// candidate class instead of silently reusing another action's.
fn rule_mod_exemption_subject(
    action: RuleModExemptionAction,
    obj: &crate::game::game_object::GameObject,
) -> bool {
    match action {
        RuleModExemptionAction::LegendRule => {
            obj.card_types.supertypes.contains(&Supertype::Legendary)
        }
        RuleModExemptionAction::ZeroLoyalty => {
            obj.card_types.core_types.contains(&CoreType::Planeswalker)
        }
        // CR 704.5a / CR 704.5b: these exempt players, so no permanent is a subject.
        RuleModExemptionAction::ZeroLife | RuleModExemptionAction::EmptyLibraryDraw => false,
    }
}

/// Per-permanent half of a rule-modification SBA exemption for the live public
/// authorities: the object is exempt when a functioning static carrier of
/// `mode` applies to it (with the candidate as the target object, CR 604.1) or
/// when a live resolved rule effect does (CR 611.2c). A single-object query
/// uses `check_static_ability`, which stops at the first static that applies;
/// the snapshot instead collects the carriers once for all its candidates. An
/// absent or wrong-action static performs no static scan.
fn object_rule_exempt_with_gate(
    state: &GameState,
    permanent_id: crate::types::identifiers::ObjectId,
    mode: &StaticMode,
    gate: RuleModExemptionGate,
) -> bool {
    let static_applies = gate.static_carriers_present
        && super::static_abilities::check_static_ability(
            state,
            mode.clone(),
            &super::static_abilities::StaticCheckContext {
                target_id: Some(permanent_id),
                ..Default::default()
            },
        );
    static_applies
        || (gate.transient_effects_present
            && super::static_abilities::transient_object_rule_applies(state, permanent_id, mode))
}

/// CR 704.5j: the legend-rule presence gate, recording the mechanical
/// `legend_rule_mode_gate_scans` counter. Called once per non-empty SBA check
/// by [`RuleModExemptionSnapshot::capture`], and live by public
/// [`legend_rule_exempt`].
fn legend_rule_exemption_gate(state: &GameState) -> RuleModExemptionGate {
    crate::game::perf_counters::record_legend_rule_mode_gate_scan();
    RuleModExemptionGate::detect(state, &LEGEND_RULE_EXEMPTION)
}

/// CR 704.5i: A planeswalker is exempt from the zero-loyalty state-based
/// action while a functioning `StaticMode::RuleModExemption { action:
/// RuleModExemptionAction::ZeroLoyalty }` static (Sanctum Lurker) or live
/// rule effect applies to it, relative to the source's controller (CR 109.5).
///
/// Single live per-object authority, mirroring [`legend_rule_exempt`].
/// Callers must evaluate live against current state and not cache the
/// result; the SBA check freezes its per-check answer in
/// `RuleModExemptionSnapshot`.
pub fn zero_loyalty_exempt(
    state: &GameState,
    permanent_id: crate::types::identifiers::ObjectId,
) -> bool {
    let gate = RuleModExemptionGate::detect(state, &ZERO_LOYALTY_EXEMPTION);
    if !gate.is_present() {
        return false;
    }
    object_rule_exempt_with_gate(state, permanent_id, &ZERO_LOYALTY_EXEMPTION, gate)
}

/// Whether an SBA check left an event unsettled — parked on a CR 616.1
/// replacement-ordering choice — so the rest of the pass must not run.
///
/// Only the checks that can pause mid-move need to report this; the others are
/// covered by the shared `mid_resolution_entry_pauses_sba` guards between them.
/// A returned `Stop` is the caller's instruction to bail immediately, which is
/// what [`move_to_graveyard_via_pipeline`] requires of anything that moves a
/// permanent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "a Stop means the SBA pass must return immediately"]
enum SbaPassControl {
    Continue,
    Stop,
}

/// CR 704.5j: If a player controls two or more legendary permanents with the same name,
/// that player chooses one and the rest are put into their owners' graveyards.
/// This is NOT destruction — indestructible does not prevent it.
/// CR 704.3: exemption membership comes from the check-start
/// [`RuleModExemptionSnapshot`], not live re-evaluation after other SBAs.
fn check_legend_rule(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
    exemptions: &RuleModExemptionSnapshot,
) -> SbaPassControl {
    // A format may declare the pre-M14 scope, which is a different rule rather
    // than a variation on this one — global and choiceless. See
    // `game::legend_scope` for what that variant models and why.
    if crate::game::legend_scope::groups_across_controllers(state) {
        return check_legend_rule_pre_m14(
            state,
            events,
            any_performed,
            battlefield_snapshot,
            exemptions,
        );
    }

    for player_idx in 0..state.players.len() {
        let player_id = state.players[player_idx].id;

        // Group legendaries by name
        let legendaries: Vec<_> = battlefield_snapshot
            .iter()
            .copied()
            .filter(|id| {
                live_battlefield_object(state, id).is_some_and(|obj| {
                    obj.controller == player_id
                        && rule_mod_exemption_subject(RuleModExemptionAction::LegendRule, obj)
                })
                // CR 704.5j + CR 704.3: a permanent exempted by a "legend rule
                // doesn't apply" effect at check start is excluded from the
                // same-name grouping.
                && !exemptions.is_exempt(RuleModExemptionAction::LegendRule, *id)
            })
            .collect();

        // Group by name. BTreeMap (not HashMap) so iteration below is
        // name-sorted and deterministic across processes — issue #4878.
        let mut by_name: std::collections::BTreeMap<String, Vec<_>> =
            std::collections::BTreeMap::new();
        for id in legendaries {
            if let Some(obj) = state.objects.get(&id) {
                by_name.entry(obj.name.clone()).or_default().push(id);
            }
        }

        // CR 704.5j: For names with 2+, pause and let the player choose which to keep.
        // One group at a time — SBA fixpoint re-runs and finds the next group after choice.
        for (name, ids) in by_name {
            if ids.len() < 2 {
                continue;
            }

            state.set_waiting_for(WaitingFor::ChooseLegend {
                player: player_id,
                legend_name: name,
                candidates: ids,
            });
            // The modern path only parks its own prompt — nothing has moved, so
            // there is no unsettled event and the pass continues as it always has.
            return SbaPassControl::Continue;
        }
    }
    SbaPassControl::Continue
}

/// CR 704.5j with the M14 controller scope relaxed: before Magic 2014 the
/// legend rule grouped same-named legendary permanents across **all**
/// controllers, and every member of a two-or-more group was put into its
/// owner's graveyard — no survivor, no choice.
///
/// Structurally this is `check_world_rule` (CR 704.5k), not the modern legend
/// rule, so it is built the same way: one global pass, a deterministic doomed
/// set, the shared SBA graveyard pipeline, and a simultaneous-departure mark.
/// It needs no `WaitingFor`, which is why the modern path's choice machinery is
/// not reused here — there is nothing to choose.
///
/// Reached only when [`crate::game::legend_scope::groups_across_controllers`]
/// says the format declares the pre-M14 scope; that module documents which of
/// the several pre-M14 forms this is.
fn check_legend_rule_pre_m14(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
    exemptions: &RuleModExemptionSnapshot,
) -> SbaPassControl {
    // BTreeMap (not HashMap) so the grouping is name-sorted and deterministic
    // across processes — issue #4878, same reason as the modern path.
    let mut by_name: std::collections::BTreeMap<String, Vec<ObjectId>> =
        std::collections::BTreeMap::new();
    for id in battlefield_snapshot.iter().copied() {
        let Some(obj) = live_battlefield_object(state, &id) else {
            continue;
        };
        if !rule_mod_exemption_subject(RuleModExemptionAction::LegendRule, obj) {
            continue;
        }
        let name = obj.name.clone();
        // CR 704.5j + CR 704.3: the same check-start per-permanent exemption
        // applies under either grouping rule.
        if exemptions.is_exempt(RuleModExemptionAction::LegendRule, id) {
            continue;
        }
        by_name.entry(name).or_default().push(id);
    }

    // Every member of a group of two or more, not all but one.
    let mut doomed: Vec<ObjectId> = by_name
        .into_values()
        .filter(|ids| ids.len() >= 2)
        .flatten()
        .collect();
    // Deterministic order, mirroring check_world_rule's stable iteration.
    doomed.sort_by_key(|id| id.0);

    let mut performed_ids = Vec::new();
    for id in doomed {
        if live_battlefield_object(state, &id).is_none() {
            continue;
        }
        // CR 704.5j + CR 614.6: the permanent is put into its owner's graveyard
        // through the replacement pipeline (Moved redirects apply). This is not
        // destruction, so indestructible does not prevent it — the pipeline is
        // entered as a state-based-action move, exactly as the modern path's
        // chosen losers are.
        // CR 616.1: bail on a replacement-order pause; the SBA fixpoint
        // re-derives the remaining doomed permanents on the next pass.
        if move_to_graveyard_via_pipeline(state, id, events) {
            return SbaPassControl::Stop;
        }
        performed_ids.push(id);
        *any_performed = true;
    }
    // CR 603.10a + CR 704.3: state-based actions are performed simultaneously,
    // so these permanents left the battlefield together — record the group so
    // co-departing leaves-the-battlefield/dies observers observe each other.
    stamp_sba_departures(state, events, &performed_ids);
    SbaPassControl::Continue
}

/// CR 702.158b + CR 113.7a + CR 400.7: whether ability source `id` has space
/// sculptor. The source incarnation's last-known characteristics answer
/// first: a departed copy (Clever Impersonator as Space Beleren, bounced to
/// hand while its sector-counter loyalty ability is still controlled) reverts
/// to its printed face on the live record, but its battlefield epoch kept
/// Space Sculptor — and the pending ability needs that epoch's designations
/// to survive. The live object record answers next in any zone (keywords
/// persist on the object across zone changes, so a departed source still
/// answers here), and the ability exists independently of its source.
fn source_has_space_sculptor(state: &GameState, id: ObjectId, incarnation: Option<u64>) -> bool {
    use crate::types::keywords::Keyword;

    if let Some(inc) = incarnation {
        if let Some(lki) = state
            .lki_by_incarnation
            .get(&id)
            .and_then(|by_inc| by_inc.get(&inc))
        {
            if lki
                .keywords
                .iter()
                .any(|k| matches!(k, Keyword::SpaceSculptor))
            {
                return true;
            }
        }
    }
    if let Some(obj) = state.objects.get(&id) {
        return obj.has_keyword(&Keyword::SpaceSculptor);
    }
    // CR 111.7: a token that left the battlefield ceases to exist and its
    // object record is purged; its last known keywords answer instead. No
    // third step exists: without the object record there is no card identity
    // left to consult, and the printed face would be the wrong authority
    // anyway (it cannot see genuine ability loss).
    state.lki_cache.get(&id).is_some_and(|lki| {
        lki.keywords
            .iter()
            .any(|k| matches!(k, Keyword::SpaceSculptor))
    })
}

/// CR 704.5u assignment precondition: a phased-in battlefield permanent with
/// space sculptor. Assignment needs a permanent — an ability on the stack
/// keeps existing designations (see below) but assigns no new ones, so the
/// assignment check reads only this half.
fn space_sculptor_permanent_live(state: &GameState) -> bool {
    use crate::types::keywords::Keyword;

    // CR 702.26b: a phased-out permanent is treated as though it does not
    // exist, so `battlefield_phased_in_ids` is the population.
    state.battlefield_phased_in_ids().iter().any(|id| {
        state
            .objects
            .get(id)
            .is_some_and(|obj| obj.has_keyword(&Keyword::SpaceSculptor))
    })
}

/// CR 702.158b keep-condition: sector designations survive while any player
/// controls a permanent with space sculptor OR an ability whose source has
/// space sculptor. Evaluated per check by [`check_sector_designation_wipe`];
/// the assignment check instead reads [`space_sculptor_permanent_live`].
fn space_sculptor_is_live(
    state: &GameState,
    waiting: &[crate::game::triggers::PendingTriggerContext],
) -> bool {
    use crate::types::ability::KeywordAction;
    use crate::types::game_state::StackEntryKind;

    if space_sculptor_permanent_live(state) {
        return true;
    }

    // Ability half (CR 113.7a): an ability on the stack, in the resolving
    // slot, or waiting to be put on the stack whose source has space
    // sculptor. Each source rides with the incarnation it had when the
    // ability was put on the stack, so a departed copy answers from its
    // battlefield epoch (CR 400.7).
    let ability_source = |kind: &StackEntryKind| -> Option<(ObjectId, Option<u64>)> {
        match kind {
            StackEntryKind::ActivatedAbility { source_id, ability } => {
                Some((*source_id, ability.source_incarnation))
            }
            StackEntryKind::TriggeredAbility {
                source_id, ability, ..
            } => Some((*source_id, ability.source_incarnation)),
            StackEntryKind::KeywordAction { action } => Some(match action {
                KeywordAction::Equip { equipment, .. } => {
                    (equipment.object_id, Some(equipment.incarnation))
                }
                KeywordAction::Crew { source, .. }
                | KeywordAction::Saddle { source, .. }
                | KeywordAction::Station { source, .. } => {
                    (source.object_id, Some(source.incarnation))
                }
            }),
            // CR 112.1: a spell is a card on the stack, not an ability.
            StackEntryKind::Spell { .. } => None,
            // Combat damage on the stack is neither a spell nor an ability.
            StackEntryKind::CombatDamage { .. } => None,
        }
    };
    state
        .stack
        .iter()
        .map(|entry| &entry.kind)
        .chain(state.resolving_stack_entry.iter().map(|entry| &entry.kind))
        .filter_map(ability_source)
        .any(|(source, incarnation)| source_has_space_sculptor(state, source, incarnation))
        || waiting
            .iter()
            .chain(state.deferred_triggers.iter())
            .any(|ctx| {
                source_has_space_sculptor(
                    state,
                    ctx.pending.source_id,
                    ctx.pending.ability.source_incarnation,
                )
            })
}

/// CR 702.158b: while no space sculptor is live, every sector designation is
/// lost. The wipe emits no event: designation loss is derived state with no
/// phase-1 consumer. The creatures-only assignment prompt half (CR 704.5u)
/// lands in phase 2.
fn check_sector_designation_wipe(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
    waiting: &[crate::game::triggers::PendingTriggerContext],
) {
    let _ = events;
    // Fast path (F4g, wipe half only): with no designation on any permanent
    // in the snapshot, the wipe loop below clears nothing whatever liveness
    // says, so skip the liveness scan. `any_performed` stays untouched.
    let any_designated = battlefield_snapshot
        .iter()
        .any(|id| live_battlefield_object(state, id).is_some_and(|obj| obj.sector.is_some()));
    if !any_designated {
        return;
    }
    // Per-check evaluation: liveness is evaluated inside this check (an
    // earlier SBA in the same pass, e.g. CR 704.5i zero loyalty removing the
    // last sculptor, can flip live→dead mid-pass), threading the pass's
    // waiting batch straight through (never `&[]`).
    if space_sculptor_is_live(state, waiting) {
        return;
    }
    // Wipe scope: every permanent in the phased-in snapshot, creatures and
    // noncreatures alike (CR 702.158b designations live on permanents).
    // Phased-out permanents keep theirs (CR 702.26b "does not exist");
    // re-exposed on phase-in, they wipe on the next pass if sculptor is
    // still not live.
    let mut cleared = false;
    for id in battlefield_snapshot.iter() {
        let Some(obj) = live_battlefield_object_mut(state, id) else {
            continue;
        };
        if obj.sector.take().is_some() {
            cleared = true;
        }
    }
    if cleared {
        *any_performed = true;
    }
}

/// CR 704.5m: An Aura attached to an illegal object or player, or that is no
/// longer attached to anything legal, is put into its owner's graveyard.
/// CR 303.4c: An enchanted object that no longer exists, or an enchanted player
/// who has left the game, is illegal — the Aura goes to its owner's graveyard.
/// CR 702.26b: Phased-out Auras are treated as though they don't exist; their
/// attachment-legality isn't checked by this SBA.
fn check_unattached_auras(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
) {
    // CR 702.103f override: Bestow Auras have a special unattached behavior —
    // when an attached bestow Aura becomes unattached (host died, host became
    // an illegal target, etc.), the bestow type-changing effect ends and the
    // permanent stays on the battlefield as an enchantment creature. This is
    // explicitly an exception to CR 704.5m, so we partition the unattached
    // Aura set: bestow Auras revert in place, non-bestow Auras go to graveyard.
    enum UnattachedAuraAction {
        /// CR 704.5m: standard — move to owner's graveyard.
        ToGraveyard,
        /// CR 702.103f: bestow Aura — revert form, stay on battlefield.
        BestowRevert,
    }

    let actions: Vec<(crate::types::identifiers::ObjectId, UnattachedAuraAction)> =
        battlefield_snapshot
            .iter()
            .copied()
            .filter_map(|id| {
                let obj = live_battlefield_object(state, &id)?;
                if !obj.card_types.core_types.contains(&CoreType::Enchantment) {
                    return None;
                }
                // CR 704.5m applies specifically to *Auras* —
                // gate on the Aura subtype so non-Aura enchantments
                // (Saga, Class, Background, Shrine, etc.) are not
                // affected. The CoreType check above is necessary but
                // not sufficient.
                let is_aura = obj
                    .card_types
                    .subtypes
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case("Aura"));
                if !is_aura {
                    return None;
                }
                // Note: the parser also routes player-attached Auras here.
                // CR 303.4c: A player who has left the game is an illegal host.
                // CR 704.5m: An Aura that is "not attached to an object or
                // player" is also put into its owner's graveyard —
                // covers the case where a target legally chosen at
                // announcement is removed before resolution can attach
                // (target destroyed by another stack effect, target left
                // the battlefield mid-resolution, etc.). Without this, an
                // orphan Aura with `attached_to = None` would persist on
                // the battlefield doing nothing. Aura cast resolution
                // sets `attached_to` synchronously, so a freshly resolved
                // Aura is never observed here with `None` — by the time
                // SBAs run, an Aura with no host genuinely has no host.
                let unattached = match obj.attached_to {
                    Some(crate::game::game_object::AttachTarget::Object(t)) => {
                        !is_valid_attachment_target(state, id, t)
                    }
                    Some(crate::game::game_object::AttachTarget::Player(pid)) => {
                        !crate::game::effects::attach::can_attach_to_player(state, id, pid)
                    }
                    None => true,
                };
                if !unattached {
                    return None;
                }
                // CR 702.103f: A bestowed Aura that becomes unattached ceases to
                // be bestowed and remains on the battlefield as a creature. This
                // overrides CR 704.5m for bestow Auras specifically.
                if obj.bestow_form.is_some() {
                    Some((id, UnattachedAuraAction::BestowRevert))
                } else {
                    Some((id, UnattachedAuraAction::ToGraveyard))
                }
            })
            .collect();

    for (id, action) in actions {
        if live_battlefield_object(state, &id).is_none() {
            continue;
        }
        match action {
            UnattachedAuraAction::ToGraveyard => {
                // CR 704.5m + CR 614.6: an Aura attached to nothing is put into
                // its owner's graveyard — a "leaves the battlefield" event that
                // must consult Moved redirects. Bail on a CR 616.1 pause.
                if move_to_graveyard_via_pipeline(state, id, events) {
                    return;
                }
            }
            UnattachedAuraAction::BestowRevert => {
                // CR 702.103f: revert in place — restore Creature form, drop
                // the synthesized Aura subtype + `enchant creature` keyword,
                // and detach from the (illegal) host so the permanent remains
                // on the battlefield unattached as an enchantment creature.
                // The host's `attachments` list was already cleaned when the
                // host changed zones.
                let old_target = state.objects.get(&id).and_then(|obj| {
                    obj.attached_to
                        .map(crate::game::effects::attach::target_ref_from_attach_target)
                });
                crate::game::casting::revert_bestow_form(state, id);
                if let Some(obj) = state.objects.get_mut(&id) {
                    obj.attached_to = None;
                }
                if let Some(old_target) = old_target
                    .as_ref()
                    .filter(|target| should_emit_sba_unattached_event(state, target))
                {
                    events.push(GameEvent::unattached(state, id, old_target.clone()));
                }
            }
        }
        *any_performed = true;
    }
}

/// CR 704.5n + CR 301.5c + CR 301.6: Equipment or Fortification attached to an
/// illegal permanent (or, per CR 704.5n, to a player at all) becomes
/// unattached. CR 704.5n names Equipment and Fortification identically — CR
/// 301.6 makes Fortification's relationship to lands the direct analog of
/// Equipment's relationship to creatures ("Rules 301.5a-f apply to
/// Fortifications in relation to lands just as they apply to Equipment in
/// relation to creatures"). Equipment/Fortification can never legally attach
/// to a player (CR 301.5/301.6), so a `Player` host is *always* illegal and
/// must be unattached on this SBA pass.
/// CR 702.26b: Phased-out Equipment/Fortification is treated as though it
/// doesn't exist.
fn check_unattached_equipment(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
) {
    let to_unattach: Vec<_> = battlefield_snapshot
        .iter()
        .copied()
        .filter(|id| {
            live_battlefield_object(state, id).is_some_and(|obj| {
                // CR 704.5n covers both subtypes identically — a card can
                // even carry both (no Oracle precedent, but the rule text
                // makes no distinction), so this is an `||` not an `match`.
                let is_equipment_or_fortification = obj
                    .card_types
                    .subtypes
                    .iter()
                    .any(|s| s == "Equipment" || s == "Fortification");
                if !is_equipment_or_fortification {
                    return false;
                }
                match obj.attached_to {
                    // CR 301.5 / CR 301.6: Equipment/Fortification must
                    // attach to an object; illegal-target check applies.
                    Some(crate::game::game_object::AttachTarget::Object(t)) => {
                        !is_valid_attachment_target(state, *id, t)
                    }
                    // CR 704.5n: attached to a player is always illegal.
                    Some(crate::game::game_object::AttachTarget::Player(_)) => true,
                    None => false,
                }
            })
        })
        .collect();

    for equipment_id in to_unattach {
        if live_battlefield_object(state, &equipment_id).is_none() {
            continue;
        }
        let old_target = live_battlefield_object(state, &equipment_id).and_then(|obj| {
            obj.attached_to
                .map(crate::game::effects::attach::target_ref_from_attach_target)
        });
        // Clear the attachment reference on the equipment. Only Object hosts
        // have an `attachments` list to clean up — Player hosts do not.
        if let Some(crate::game::game_object::AttachTarget::Object(old_target_id)) = state
            .objects
            .get(&equipment_id)
            .and_then(|obj| obj.attached_to)
        {
            if let Some(old_target) = state.objects.get_mut(&old_target_id) {
                old_target.attachments.retain(|&id| id != equipment_id);
            }
        }
        if let Some(equipment) = live_battlefield_object_mut(state, &equipment_id) {
            equipment.attached_to = None;
        }
        if let Some(old_target) = old_target
            .as_ref()
            .filter(|target| should_emit_sba_unattached_event(state, target))
        {
            events.push(GameEvent::unattached(
                state,
                equipment_id,
                old_target.clone(),
            ));
        }
        *any_performed = true;
    }
}

fn should_emit_sba_unattached_event(
    state: &GameState,
    old_target: &crate::types::ability::TargetRef,
) -> bool {
    match old_target {
        crate::types::ability::TargetRef::Object(target_id) => state
            .objects
            .get(target_id)
            .is_some_and(|obj| obj.zone == Zone::Battlefield),
        crate::types::ability::TargetRef::Player(_) => true,
    }
}

/// CR 704.5y + CR 303.7a: If a permanent has more than one Role controlled
/// by the same player attached to it, each of those Roles except the one
/// with the most recent timestamp is put into its owner's graveyard.
///
/// Grouping is per-(host, role-controller) — NOT per-name. Two same-controller
/// Roles with different names (Cursed + Royal) on one creature collapse to
/// one. Two different-controller Roles on one creature both stay.
///
/// CR 702.26b: Phased-out Roles are skipped via `battlefield_phased_in_ids`.
fn check_role_uniqueness(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
) {
    use crate::game::game_object::AttachTarget;
    use crate::types::identifiers::ObjectId;
    use std::collections::HashMap;

    // (host_creature, role_controller) → Vec<(role_id, timestamp)>
    let mut groups: HashMap<(ObjectId, PlayerId), Vec<(ObjectId, u64)>> = HashMap::new();
    for &id in battlefield_snapshot {
        let Some(obj) = live_battlefield_object(state, &id) else {
            continue;
        };
        if !obj.card_types.subtypes.iter().any(|s| s == "Role") {
            continue;
        }
        // CR 303.7: Roles are Auras and only attach to permanents (Object hosts).
        let Some(AttachTarget::Object(host)) = obj.attached_to else {
            continue;
        };
        groups
            .entry((host, obj.controller))
            .or_default()
            .push((id, obj.timestamp));
    }

    // Iterate in deterministic order so test/log output is stable.
    let mut keys: Vec<_> = groups.keys().copied().collect();
    keys.sort_by_key(|(host, ctrl)| (host.0, ctrl.0));

    for key in keys {
        let mut roles = groups.remove(&key).unwrap();
        if roles.len() < 2 {
            continue;
        }
        // CR 613.7 timestamp ordering — newest survives, older ones go to graveyard.
        // Tie-break by ObjectId so behavior is deterministic when timestamps collide.
        roles.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0 .0.cmp(&a.0 .0)));
        for (id, _) in roles.into_iter().skip(1) {
            if live_battlefield_object(state, &id).is_none() {
                continue;
            }
            // CR 704.5y + CR 614.6: the older Role is put into its owner's
            // graveyard through the replacement pipeline. Bail on a CR 616.1
            // pause (the fixpoint re-derives the rest).
            if move_to_graveyard_via_pipeline(state, id, events) {
                return;
            }
            *any_performed = true;
        }
    }
}

/// CR 704.5k + CR 613.7a/d: the timestamp at which `obj` began having the world
/// supertype — the basis for "shortest time held" in the world rule.
///
/// - **Printed world** (world present in `base_card_types.supertypes`): held
///   since the permanent entered its current zone, so the entry timestamp is
///   the authority (CR 613.7d). A permanent that both prints world AND is
///   re-granted world keeps its entry timestamp — the printed check comes first.
/// - **Granted world** (world only present via a continuous
///   `AddSupertype { World }` effect): the recipient began having world at the
///   *later* of its own entry timestamp and the moment the grant began applying
///   — world is present only while both the recipient is on the battlefield and
///   the grant applies, so the later of the two is when both first held. The
///   grant's start is the granting effect's timestamp, which for a printed
///   static ability is the granting source's own entry timestamp (CR 613.7a: a
///   static-ability effect's timestamp is the later of the source object's
///   timestamp or the ability-creating effect's). We take the earliest
///   currently-active matching grant (so an older grant governs when several
///   apply) and `max` it with the recipient's entry timestamp.
///
/// Grant matching mirrors `apply_continuous_effect_filtered` (layers.rs) exactly:
/// a grant governs `obj` only if `obj` matches the effect's `affected_filter`
/// AND the effect's per-recipient `condition` evaluates true — so a
/// condition-false grant cannot yield a spuriously early acquisition. Grants are
/// already source-condition-gated at collection time by
/// `collect_shared_active_continuous_effects`, so only recipient-context
/// conditions survive here (dropped to `None` otherwise). If no grant matches
/// (defensive: the layered supertype came from something this scan can't see),
/// fall back to the entry timestamp.
fn world_acquisition_timestamp(
    state: &GameState,
    obj: &crate::game::game_object::GameObject,
) -> u64 {
    use crate::types::ability::ContinuousModification;
    use crate::types::card_type::Supertype;

    // CR 613.7d: a printed-world permanent has held the supertype since entry.
    // Discriminate on the BASE characteristics (CR 205.4b: supertypes are
    // independent of card type and are only lost via effects) — the layered
    // `card_types` view can't distinguish printed from granted world.
    if obj.base_card_types.supertypes.contains(&Supertype::World) {
        return obj.timestamp;
    }

    // CR 613.7a: granted world — earliest active matching grant, `max`'d with
    // the recipient's own entry timestamp ("whichever is later").
    #[expect(clippy::disallowed_methods, reason = "timestamp order")]
    let earliest_grant = layers::collect_shared_active_continuous_effects(state)
        .into_iter()
        .filter(|effect| {
            matches!(
                effect.modification,
                ContinuousModification::AddSupertype {
                    supertype: Supertype::World
                }
            )
        })
        .filter(|effect| {
            // Mirror apply_continuous_effect_filtered (layers.rs:4314-4332):
            // recipient must match affected_filter AND the effect's condition.
            let condition_controller = layers::active_effect_condition_controller(state, effect);
            let ctx = crate::game::filter::FilterContext::from_source_with_controller(
                effect.source_id,
                condition_controller,
            );
            crate::game::filter::matches_target_filter(state, obj.id, &effect.affected_filter, &ctx)
                && effect.condition.as_ref().is_none_or(|condition| {
                    layers::evaluate_condition_with_recipient(
                        state,
                        condition,
                        condition_controller,
                        effect.source_id,
                        obj.id,
                    )
                })
        })
        .map(|effect| effect.timestamp)
        .min();

    match earliest_grant {
        Some(grant_ts) => obj.timestamp.max(grant_ts),
        None => obj.timestamp,
    }
}

/// CR 704.5k: The "world rule". If two or more permanents have the world
/// supertype, all except the one that has had the world supertype for the
/// shortest amount of time are put into their owners' graveyards. On a tie for
/// the shortest amount of time, all of them are.
///
/// Unlike the legend rule (CR 704.5j, per-player) this is **global** — there is
/// no controller qualifier, so all world permanents across the battlefield form
/// a single group. It is also choiceless (no player selection), so it is
/// modeled on `check_role_uniqueness` rather than `check_legend_rule`.
///
/// CR 613.7a + CR 613.7d: "time held the world supertype" is NOT simply the
/// permanent's battlefield-entry timestamp. A printed-world permanent has held
/// the supertype since it entered (CR 613.7d), but a permanent can also GAIN
/// world post-entry via a continuous type-changing effect
/// (`ContinuousModification::AddSupertype { World }`). For a granted world the
/// acquisition time is the timestamp of the granting continuous effect (CR
/// 613.7a), and per CR 613.7a it is the *later* of the recipient's entry
/// timestamp and the grant's timestamp. `world_acquisition_timestamp` computes
/// this per permanent; the permanent that has held the supertype for the
/// *shortest* time is the one with the *highest* acquisition timestamp.
///
/// CR 702.26b: only phased-in permanents are considered — `battlefield_snapshot`
/// is `battlefield_phased_in_ids`.
fn check_world_rule(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
) {
    // CR 704.5k: one global pass — no controller grouping. Membership uses the
    // LAYERED supertype view (`card_types`), so a permanent that gained world
    // via a continuous effect is included; the per-permanent "time held" basis
    // is `world_acquisition_timestamp` (printed → entry; granted → CR 613.7a).
    let worlds: Vec<(ObjectId, u64)> = battlefield_snapshot
        .iter()
        .filter_map(|id| {
            let obj = live_battlefield_object(state, id)?;
            obj.card_types
                .supertypes
                .contains(&Supertype::World)
                .then(|| (*id, world_acquisition_timestamp(state, obj)))
        })
        .collect();

    // CR 704.5k: the rule applies only with "two or more" world permanents.
    if worlds.len() < 2 {
        return;
    }

    // If tied, every world permanent is doomed; otherwise the unique newest survives.
    // CR 801.12: under a limited range of influence, the world rule applies to
    // a permanent only if other world permanents are within its controller's
    // range of influence.
    let mut doomed: Vec<ObjectId> = match state.range_snapshot.as_ref() {
        None => {
            // CR 613.7a: survivor = shortest time held = highest acquisition timestamp.
            // Safe: len >= 2. `newest`/`tied` are Copy and borrow `worlds` here, so the
            // borrow ends before the `into_iter()` consume below.
            #[expect(clippy::disallowed_methods, reason = "timestamp order")]
            let newest = worlds.iter().map(|(_, ts)| *ts).max().unwrap();
            // CR 704.5k: on a tie for newest (shortest time held), all of them die.
            let tied = worlds.iter().filter(|(_, ts)| *ts == newest).count() > 1;
            worlds
                .into_iter()
                .filter(|(_, ts)| tied || *ts != newest)
                .map(|(id, _)| id)
                .collect()
        }
        Some(snapshot) => worlds
            .iter()
            .filter_map(|(id, ts)| {
                let controller = live_battlefield_object(state, id)?.controller;
                let has_newer_or_tied = worlds.iter().any(|(other_id, other_ts)| {
                    other_id != id
                        && crate::game::range::object_in_range(
                            state, snapshot, controller, *other_id,
                        )
                        && *other_ts >= *ts
                });
                has_newer_or_tied.then_some(*id)
            })
            .collect(),
    };
    // Deterministic order (mirror check_role_uniqueness's stable iteration).
    doomed.sort_by_key(|id| id.0);

    let mut performed_ids = Vec::new();
    for id in doomed {
        if live_battlefield_object(state, &id).is_none() {
            continue;
        }
        // CR 704.5k + CR 614.6: the world permanent is put into its owner's
        // graveyard through the replacement pipeline (Moved redirects apply).
        // CR 616.1: bail on a replacement-order pause; the fixpoint re-derives
        // the remaining doomed permanents on the next pass.
        if move_to_graveyard_via_pipeline(state, id, events) {
            return;
        }
        performed_ids.push(id);
        *any_performed = true;
    }
    // CR 603.10a + CR 704.3: state-based actions are performed simultaneously, so
    // these permanents left the battlefield together — record the group so
    // co-departing leaves-the-battlefield/dies observers observe each other.
    stamp_sba_departures(state, events, &performed_ids);
}

/// CR 704.5i + CR 306.9: A planeswalker with loyalty 0 is put into its owner's
/// graveyard, unless a functioning `StaticMode::RuleModExemption { action:
/// RuleModExemptionAction::ZeroLoyalty }` static (Sanctum Lurker) applies to it.
/// The affected filter is evaluated per planeswalker, relative to the static
/// source's controller (CR 109.5).
/// CR 704.3: exemption membership comes from the check-start
/// [`RuleModExemptionSnapshot`] captured before any battlefield-mutating SBA.
fn check_zero_loyalty(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
    exemptions: &RuleModExemptionSnapshot,
) {
    let to_destroy: Vec<_> = battlefield_snapshot
        .iter()
        .copied()
        .filter(|id| {
            live_battlefield_object(state, id).is_some_and(|obj| {
                rule_mod_exemption_subject(RuleModExemptionAction::ZeroLoyalty, obj)
                    && obj.loyalty(Reader::Rule).is_some_and(|l| l == 0)
                    && !exemptions.is_exempt(RuleModExemptionAction::ZeroLoyalty, *id)
            })
        })
        .collect();

    let mut performed_ids = Vec::new();
    for &id in &to_destroy {
        if live_battlefield_object(state, &id).is_none() {
            continue;
        }
        // CR 704.5i + CR 614.6: zero-loyalty death must consult Moved redirects.
        if move_to_graveyard_via_pipeline(state, id, events) {
            return;
        }
        performed_ids.push(id);
        *any_performed = true;
    }
    // CR 603.10a + CR 704.3: state-based actions are performed simultaneously, so
    // these permanents left the battlefield together — record the group so
    // co-departing leaves-the-battlefield/dies observers observe each other.
    stamp_sba_departures(state, events, &performed_ids);
}

/// CR 704.5s + CR 704.5v + CR 704.6f + CR 603.3 + CR 704.3: is `source` the
/// source of an ability that has triggered but not yet left the stack? SBAs are
/// performed before waiting triggered abilities are put on the stack, so an
/// ability that has triggered may still be waiting in the batch the caller is
/// about to place (CR 510.3a combat damage) or parked in the deferred queue.
/// The stack, that batch and the queue are consulted.
pub(crate) fn is_source_of_ability_not_yet_left_stack(
    state: &GameState,
    waiting: &[crate::game::triggers::PendingTriggerContext],
    source: ObjectId,
) -> bool {
    use crate::types::game_state::StackEntryKind;

    let ability_on_stack = state.stack.iter().any(|entry| {
        matches!(
            &entry.kind,
            StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == source
        )
    });
    ability_on_stack
        || waiting
            .iter()
            .chain(state.deferred_triggers.iter())
            .any(|ctx| ctx.pending.source_id == source)
}

/// CR 704.5v + CR 704.5w: a battle with defense 0 is put into its owner's
/// graveyard. The rule is split across two sub-rules by battle type, and only
/// the Siege half carries a trigger-on-stack deferral:
///
/// > 704.5v If a Siege battle has defense 0 and it isn't the source of an
/// > ability that has triggered but not yet left the stack, it's put into its
/// > owner's graveyard.
///
/// > 704.5w If a non-Siege battle has defense 0, it's put into its owner's
/// > graveyard.
///
/// CR 310.12b is why the carve-out is Siege-shaped: a Siege's intrinsic "when
/// the last defense counter is removed from this permanent, exile it, then you
/// may cast it transformed without paying its mana cost" has to find its source
/// still on the battlefield when it resolves. A battle with any other battle
/// type has no such intrinsic, so CR 704.5w grants it no deferral — it is put
/// into its owner's graveyard immediately, even with one of its own triggered
/// abilities still on the stack. The Siege deferral consults both the stack
/// and the caller's waiting batch (`is_source_of_ability_not_yet_left_stack`).
fn check_zero_defense(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
    waiting: &[crate::game::triggers::PendingTriggerContext],
) {
    let to_destroy: Vec<_> = battlefield_snapshot
        .iter()
        .copied()
        .filter(|id| {
            let obj = match live_battlefield_object(state, id) {
                Some(o) => o,
                None => return false,
            };
            if !obj.card_types.core_types.contains(&CoreType::Battle) {
                return false;
            }
            if obj.defense(Reader::Rule).unwrap_or(0) != 0 {
                return false;
            }
            // CR 704.5w: a non-Siege battle has no trigger-on-stack deferral —
            // it dies now.
            if !has_siege_type(obj) {
                return true;
            }
            // CR 704.5v: a Siege is spared while one of its own abilities has
            // triggered but not yet left the stack (on the stack or in the
            // caller's waiting batch; mirrors the CR 715.4 Saga deferral), so
            // its CR 310.12b victory trigger can resolve.
            !is_source_of_ability_not_yet_left_stack(state, waiting, *id)
        })
        .collect();

    let mut performed_ids = Vec::new();
    for &id in &to_destroy {
        if live_battlefield_object(state, &id).is_none() {
            continue;
        }
        // CR 704.5v + CR 614.6: zero-defense battle death must consult redirects.
        if move_to_graveyard_via_pipeline(state, id, events) {
            return;
        }
        performed_ids.push(id);
        *any_performed = true;
    }
    // CR 603.10a + CR 704.3: state-based actions are performed simultaneously, so
    // these permanents left the battlefield together — record the group so
    // co-departing leaves-the-battlefield/dies observers observe each other.
    stamp_sba_departures(state, events, &performed_ids);
}

/// CR 704.5p (+ CR 310.10 for the battle half): the full "this permanent may not
/// be attached to anything" state-based action, expressed as its two printed
/// sentences.
///
/// > 704.5p If a battle or creature is attached to an object or player, it
/// > becomes unattached and remains on the battlefield. Similarly, if any
/// > nonbattle, noncreature permanent that's neither an Aura, an Equipment, nor
/// > a Fortification is attached to an object or player, it becomes unattached
/// > and remains on the battlefield.
///
/// Both sentences unattach and LEAVE THE PERMANENT ON THE BATTLEFIELD — unlike
/// CR 704.5m, where an illegally-attached Aura goes to its owner's graveyard.
///
/// This generalizes the former `check_battle_unattached`, which implemented only
/// the `CoreType::Battle` fragment of sentence 1. The widening is what makes the
/// class-level cases work: March of the Machines animating an Equipment (whose
/// own reminder text is this rule restated on a card), Ensoul Artifact on an
/// Equipment, a Licid whose CR 116.2c animation effect has ended, and any
/// attached permanent that is none of Aura/Equipment/Fortification.
///
/// CR 604.2 + CR 704.3: the predicate reads LAYER-DERIVED characteristics
/// (`core_types`, `subtypes`), not printed ones. `check_state_based_actions`
/// flushes layers once on entry, before its bounded iteration loop, so a type
/// change made by the action that led to this check (e.g.
/// `GameState::end_continuous_effect` marking layers full) is already visible on
/// the first iteration. A type change caused by an SBA *within* the loop is seen
/// one outer `check_state_based_actions` call later — the same latency every
/// other type-reading SBA already has. Do not restructure the loop for it.
fn check_illegal_attachment_unattach(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
) {
    let to_unattach: Vec<_> = battlefield_snapshot
        .iter()
        .copied()
        .filter(|id| {
            live_battlefield_object(state, id).is_some_and(|obj| {
                if obj.attached_to.is_none() {
                    return false;
                }
                // CR 704.5p sentence 1: "If a battle or creature is attached to
                // an object or player, it becomes unattached and remains on the
                // battlefield."
                let sentence_1 = obj.card_types.core_types.contains(&CoreType::Battle)
                    || obj.card_types.core_types.contains(&CoreType::Creature);
                // CR 704.5p sentence 2: "Similarly, if any nonbattle,
                // noncreature permanent that's neither an Aura, an Equipment,
                // nor a Fortification is attached to an object or player, it
                // becomes unattached and remains on the battlefield."
                //
                // CR 205.3h + CR 303.7 + CR 111.10j: Role is an enchantment
                // subtype carried by permanents that are ALSO Auras ("Some Aura
                // enchantments also have the subtype 'Role'"; a Cursed Role
                // token is "a colorless Aura Role enchantment token"), so the
                // `Aura` test below already excludes every Role.
                //
                // `eq_ignore_ascii_case` follows `check_unattached_auras`, the
                // safer of the two existing conventions in this module.
                let sentence_2 = !sentence_1
                    && !obj.card_types.subtypes.iter().any(|s| {
                        s.eq_ignore_ascii_case("Aura")
                            || s.eq_ignore_ascii_case("Equipment")
                            || s.eq_ignore_ascii_case("Fortification")
                    });
                sentence_1 || sentence_2
            })
        })
        .collect();

    for attachment_id in to_unattach {
        if live_battlefield_object(state, &attachment_id).is_none() {
            continue;
        }
        // CR 701.3d: capture the host BEFORE mutating, so the event names what
        // the permanent ceased to be attached to.
        let old_target = live_battlefield_object(state, &attachment_id).and_then(|obj| {
            obj.attached_to
                .map(crate::game::effects::attach::target_ref_from_attach_target)
        });
        // Remove from host's attachments list first. Only Object hosts have an
        // `attachments` list; Player hosts (CR 303.4 + CR 702.5d) do not.
        if let Some(crate::game::game_object::AttachTarget::Object(host)) = state
            .objects
            .get(&attachment_id)
            .and_then(|obj| obj.attached_to)
        {
            if let Some(host_obj) = state.objects.get_mut(&host) {
                host_obj.attachments.retain(|&id| id != attachment_id);
            }
        }
        if let Some(attachment) = live_battlefield_object_mut(state, &attachment_id) {
            attachment.attached_to = None;
        }
        // CR 701.3d: "If an Aura, Equipment, or Fortification that was attached
        // to an object or player ceases to be attached to it, that counts as
        // 'becoming unattached'." Emitted through the same filter the CR 704.5n
        // path uses, so `trigger_matchers::match_unattach` observers see this
        // sweep exactly as they see that one. The former battle-only
        // implementation emitted nothing; under the widening that omission would
        // have propagated to a far larger class.
        //
        // Deliberately hand-mutates rather than routing through
        // `effects::attach::unattach`: that helper flushes layers per object and
        // records a CR 734 journal command, and neither existing SBA unattach
        // path journals or flushes. (The counter and cease SBAs, by contrast, do
        // journal through their own removal paths.)
        if let Some(old_target) = old_target
            .as_ref()
            .filter(|target| should_emit_sba_unattached_event(state, target))
        {
            events.push(GameEvent::unattached(
                state,
                attachment_id,
                old_target.clone(),
            ));
        }
        *any_performed = true;
    }
}

/// CR 704.5x + CR 310.11 + CR 310.12a: If a battle that isn't being
/// attacked has no protector, an illegal protector, or (for Sieges) a protector
/// that equals its controller, its controller chooses a legal protector. If no
/// legal player exists, the battle is put into its owner's graveyard.
///
/// When multiple legal candidates exist (3+ player games), the SBA pauses with
/// `WaitingFor::BattleProtectorChoice` so the controller can choose interactively
/// (mirrors `check_legend_rule`). 2-player games and singleton candidate lists
/// auto-apply — the CR-mandated "controller chooses" is vacuous over a one-element
/// choice space.
fn check_battle_protector(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
) {
    // Snapshot battlefield battles and whether each is currently being attacked.
    let being_attacked: HashSet<crate::types::identifiers::ObjectId> = state
        .combat
        .as_ref()
        .map(|combat| {
            combat
                .attackers
                .iter()
                .filter_map(|a| match a.attack_target {
                    crate::game::combat::AttackTarget::Battle(id) => Some(id),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();

    let battle_ids: Vec<_> = battlefield_snapshot
        .iter()
        .copied()
        .filter(|id| {
            live_battlefield_object(state, id)
                .is_some_and(|obj| obj.card_types.core_types.contains(&CoreType::Battle))
        })
        .collect();

    for battle_id in battle_ids {
        let Some(battle) = live_battlefield_object(state, &battle_id) else {
            continue;
        };
        let controller = battle.controller;
        let is_siege = has_siege_type(battle);
        let protector = battle.protector();

        // Legal protectors for a Siege are opponents of the controller (CR 310.12a).
        // For non-Siege battles with no battle type, CR 310.9a says the controller
        // becomes the protector; we treat the controller as legal in that case.
        let protector_legal = match protector {
            Some(p) if is_siege => crate::game::players::opponents(state, controller).contains(&p),
            Some(_) => true,
            None => false,
        };

        if protector_legal {
            continue;
        }
        if being_attacked.contains(&battle_id) {
            // CR 310.11: Only applies to battles that aren't being attacked.
            continue;
        }

        // Compute legal choices.
        // CR 310.12a: a Siege's controller "must choose its protector from among their
        // opponents", and CR 704.5x's SBA phrasing — "no player IN THE GAME designated as
        // its protector ... chooses an appropriate player" — seats CR 102.1 directly on
        // this seam. A CHOICE, not a target (CR 115.10a), so the candidate list is the
        // CHOOSABLE opponents. The pre-existing `eliminated_players` filter is LEFT IN
        // PLACE: `is_alive` reads `Player::is_eliminated` while this reads
        // `GameState::eliminated_players` — two different stores whose equivalence is not
        // measured here, so deleting the redundant filter would smuggle an unmeasured
        // behaviour change into a one-token routing.
        let legal_choices: Vec<PlayerId> = if is_siege {
            crate::game::players::choosable_opponents(state, controller)
                .into_iter()
                .filter(|p| !state.eliminated_players.contains(p))
                .collect()
        } else {
            // CR 310.9a: With no battle types, controller is the protector.
            vec![controller]
        };

        match legal_choices.len() {
            0 => {
                if live_battlefield_object(state, &battle_id).is_none() {
                    continue;
                }
                // CR 310.11 / CR 704.5x + CR 614.6: No legal protector exists —
                // the battle is put into the graveyard, a "leaves the
                // battlefield" event that must consult Moved redirects. Bail on a
                // CR 616.1 pause (the SBA fixpoint re-runs and finds the rest).
                if move_to_graveyard_via_pipeline(state, battle_id, events) {
                    return;
                }
                *any_performed = true;
            }
            1 => {
                if live_battlefield_object(state, &battle_id).is_none() {
                    continue;
                }
                // Singleton choice space — "controller chooses" is vacuous.
                // Preserves the 2-player fast path (exactly one legal opponent).
                let chosen = legal_choices[0];
                if let Some(obj) = live_battlefield_object_mut(state, &battle_id) {
                    obj.chosen_attributes.retain(|a| {
                        !matches!(a, crate::types::ability::ChosenAttribute::Player(_))
                    });
                    obj.chosen_attributes
                        .push(crate::types::ability::ChosenAttribute::Player(chosen));
                }
                *any_performed = true;
            }
            _ => {
                if live_battlefield_object(state, &battle_id).is_none() {
                    continue;
                }
                // CR 310.11 + CR 704.5x: multiple legal protectors —
                // the controller must choose. Pause the SBA fixpoint and yield
                // a WaitingFor (mirrors `check_legend_rule`). The SBA re-runs
                // on the next apply and finds any remaining battles.
                state.set_waiting_for(WaitingFor::BattleProtectorChoice {
                    player: controller,
                    battle_id,
                    candidates: legal_choices,
                });
                return;
            }
        }
    }
}

/// CR 704.5u + native transport: the most creatures one sector-assignment
/// prompt may offer. A thousands-strong mandatory choice answered in a single
/// submission exceeds the native 64 KiB inbound frame ceiling, so the prompt
/// chunks to this size and the SBA fixpoint re-parks the remainder on Priority
/// resumption until every unassigned creature is assigned. Sized so the
/// largest representable full-cap submission (20-digit storage ids, `Alpha`)
/// still fits: 1,024 × ~53 B ≈ 54 KiB.
pub const MAX_SECTOR_PROMPT_CREATURES: usize = 1024;

/// CR 704.5u: If a creature isn't assigned to a sector, its controller assigns
/// it to one. Opponents assign first: non-sculptor-controllers, then sculptor
/// controllers, APNAP within each group (CR 101.4). One player per pass — the
/// SBA fixpoint re-runs for the next player, or re-prompts if new unassigned
/// creatures appeared (tokens, late entry).
///
/// Group key (pinned): controls a phased-in battlefield permanent with space
/// sculptor — the permanent half of liveness. Stack/waiting ability sources
/// do not move players between groups.
///
/// Last prompting position in the pass (wired after the battle-protector
/// check): when co-pending with legend/battle prompts this is the VISIBLE
/// prompt — last-park-wins (`set_waiting_for` overwrites unconditionally and
/// parking sets nothing, so the loop exits with the last park showing).
/// Sector prompts drain first (one player per fixpoint round), then
/// legend/battle re-park.
///
/// Emits no event (derived-state write; the wipe half likewise emits none),
/// and a park leaves `any_performed` untouched (legend/battle pattern).
fn check_sector_assignment(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
    waiting: &[crate::game::triggers::PendingTriggerContext],
) {
    let _ = events;
    let _ = any_performed;
    // Assignment needs a battlefield permanent (CR 704.5u): an ability on the
    // stack keeps existing designations but assigns no new ones, so unlike
    // the wipe this check reads the permanent half only. (`waiting` stays in
    // the shared check signature, never `&[]` at call sites.)
    let _ = waiting;
    if !space_sculptor_permanent_live(state) {
        return;
    }
    // Unassigned battlefield creatures in ascending id order — the parked
    // payload order. No singleton-choice fast path: a 3-way choice is never
    // vacuous (unlike battle's, deliberately not mirrored).
    let mut unassigned: Vec<ObjectId> = battlefield_snapshot
        .iter()
        .copied()
        .filter(|id| {
            live_battlefield_object(state, id).is_some_and(|obj| {
                obj.card_types.core_types.contains(&CoreType::Creature) && obj.sector.is_none()
            })
        })
        .collect();
    if unassigned.is_empty() {
        return;
    }
    unassigned.sort();
    // Sculptor-controller set: controls a phased-in battlefield permanent
    // with space sculptor (mirrors the permanent half of liveness).
    let sculptor_controllers: HashSet<PlayerId> = battlefield_snapshot
        .iter()
        .filter_map(|id| live_battlefield_object(state, id))
        .filter(|obj| obj.has_keyword(&Keyword::SpaceSculptor))
        .map(|obj| obj.controller)
        .collect();
    // CR 101.4 APNAP from the active player via `next_player_in_turn_order`
    // (Reversed-honoring, skips eliminated). The visited guard also covers
    // an eliminated active seat, which the walker never returns to.
    let mut apnap = vec![state.active_player];
    let mut next = crate::game::players::next_player_in_turn_order(state, state.active_player);
    while next != state.active_player && !apnap.contains(&next) {
        apnap.push(next);
        next = crate::game::players::next_player_in_turn_order(state, next);
    }
    // Two groups — non-sculptor-controllers first, then sculptor
    // controllers — skipping eliminated players and players with no
    // unassigned creatures. One player per pass: park and bare-return.
    for group_sculptor in [false, true] {
        for player in apnap.iter().copied() {
            if !crate::game::players::is_alive(state, player) {
                continue;
            }
            if sculptor_controllers.contains(&player) != group_sculptor {
                continue;
            }
            // Chunked (see `MAX_SECTOR_PROMPT_CREATURES`): the remainder
            // re-parks through the fixpoint once this chunk is answered, so
            // a thousands-strong mandatory choice still completes.
            let creatures: Vec<ObjectId> = unassigned
                .iter()
                .copied()
                .filter(|id| {
                    live_battlefield_object(state, id).is_some_and(|obj| obj.controller == player)
                })
                .take(MAX_SECTOR_PROMPT_CREATURES)
                .collect();
            if creatures.is_empty() {
                continue;
            }
            state.set_waiting_for(WaitingFor::SectorAssignment { player, creatures });
            return;
        }
    }
}

/// CR 704.5s + CR 715.4: Sacrifice Sagas that have reached their final chapter,
/// unless an ability of this Saga has triggered but not yet left the stack, or a
/// lore counter was just added (its chapter trigger is not collected yet).
fn check_saga_sacrifice(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
    waiting: &[crate::game::triggers::PendingTriggerContext],
) {
    let to_sacrifice: Vec<_> = battlefield_snapshot
        .iter()
        .copied()
        .filter(|id| {
            let obj = match live_battlefield_object(state, id) {
                Some(o) => o,
                None => return false,
            };
            let final_ch = match obj.final_chapter_number() {
                Some(n) => n,
                None => return false,
            };
            let lore_count = obj
                .counters(Reader::Rule)
                .get(&CounterType::Lore)
                .copied()
                .unwrap_or(0);
            if lore_count < final_ch {
                return false;
            }

            // CR 715.4: not while an ability of this Saga has triggered but not
            // yet left the stack.
            if is_source_of_ability_not_yet_left_stack(state, waiting, *id) {
                return false;
            }

            // CR 715.4 deferral: A lore counter was just added in this SBA batch —
            // process_triggers hasn't run yet, so defer sacrifice for one pass.
            let pending_lore_event = events.iter().any(|e| {
                matches!(
                    e,
                    GameEvent::CounterAdded {
                        object_id,
                        counter_type: CounterType::Lore,
                        ..
                    } if *object_id == *id
                )
            });
            !pending_lore_event
        })
        .collect();

    for saga_id in to_sacrifice {
        let Some(saga) = live_battlefield_object(state, &saga_id) else {
            continue;
        };
        let owner = saga.owner;
        let final_ch = match saga.final_chapter_number() {
            Some(n) => n,
            None => continue,
        };
        let lore_count = saga
            .counters(Reader::Rule)
            .get(&CounterType::Lore)
            .copied()
            .unwrap_or(0);
        if lore_count < final_ch {
            continue;
        }
        // CR 704.5s + CR 614.6: the final-chapter Saga is sacrificed (put into
        // its owner's graveyard) — a "leaves the battlefield" event that must
        // consult Moved redirects. Bail on a CR 616.1 pause (the SBA fixpoint
        // re-runs and finds any remaining Sagas).
        if move_to_graveyard_via_pipeline(state, saga_id, events) {
            return;
        }
        events.push(GameEvent::permanent_sacrificed(state, saga_id, owner));
        *any_performed = true;
    }
}

/// CR 704.5q: If a permanent has both +1/+1 and -1/-1 counters, remove pairs until
/// only one type remains.
/// CR 702.26b: Phased-out permanents are treated as though they don't exist;
/// their counters aren't touched by this SBA.
///
/// The removal goes through `apply_counter_removal`, the single counter-removal
/// authority: it journals the edit, prunes zero entries, marks the layers dirty
/// (P/T counters, CR 613.4c), retires "for as long as it has a +1/+1 counter"
/// durations (CR 611.2b), and emits one `CounterRemoved` event per kind so
/// counter-removal triggers see the annihilation (Protean Hydra ruling).
fn check_counter_cancellation(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
    battlefield_snapshot: &[ObjectId],
) {
    for &obj_id in battlefield_snapshot {
        let Some(obj) = live_battlefield_object(state, &obj_id) else {
            continue;
        };
        let p1p1 = obj
            .counters(Reader::Rule)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0);
        let m1m1 = obj
            .counters(Reader::Rule)
            .get(&CounterType::Minus1Minus1)
            .copied()
            .unwrap_or(0);
        let cancel = p1p1.min(m1m1);
        if cancel > 0 {
            // CR 704.5q: Remove N of each where N = min(+1/+1, -1/-1)
            let removed_p1p1 = crate::game::effects::counters::apply_counter_removal(
                state,
                obj_id,
                CounterType::Plus1Plus1,
                cancel,
                events,
            );
            let removed_m1m1 = crate::game::effects::counters::apply_counter_removal(
                state,
                obj_id,
                CounterType::Minus1Minus1,
                cancel,
                events,
            );
            if removed_p1p1 > 0 || removed_m1m1 > 0 {
                *any_performed = true;
            }
        }
    }
}

/// CR 704.5d: A token that's in a zone other than the battlefield ceases to exist.
/// CR 704.5e + CR 707.10a: A copy of a card in a zone other than the stack or the
/// battlefield also ceases to exist. Both are checked here because both are
/// non-card objects swept by the same removal loop. The stack is excluded for both
/// so spell copies (and copies of cards resolving as spells) finish resolving
/// before the next SBA check; the battlefield is legal for a copy of a card
/// (CR 707.10f) but not for a token off-battlefield. CR 723.3c exempts the linked
/// prepare-spell copy in exile while its prepared permanent remains on the
/// battlefield; that exemption lives in the shared copy predicate.
fn check_token_cease_to_exist(state: &mut GameState, any_performed: &mut bool) {
    let mut tokens_to_remove: Vec<(
        crate::types::identifiers::ObjectId,
        Zone,
        crate::types::player::PlayerId,
    )> = state
        .objects
        .iter()
        .filter(|(_, obj)| {
            // Horde-deck-token exemption (casual Horde Magic variant): a token
            // that IS a Horde deck card lives outside the battlefield by
            // design (library placeholders, the Boss pile, the command zone,
            // boss-deck graveyard instances), so it is NOT swept here. The
            // same flag carves these tokens out of the CR 111.8 movement
            // freeze (`zones::token_cannot_change_zones`) — boss-deck loops
            // move them by design, while classic decks never move theirs.
            // Not a CR-sanctioned rule; Horde Magic is casual.
            !obj.is_horde_deck_token
                && (zones::token_is_outside_battlefield_and_stack(state, obj)
                    || zones::copy_of_card_outside_battlefield_and_stack(state, obj))
        })
        .map(|(id, obj)| (*id, obj.zone, obj.owner))
        .collect();
    // CR 704.3: the sweep is one simultaneous event, so its order carries no rule; zone order
    // makes the recorded ceases a function of the board rather than of the object map's hashing.
    if tokens_to_remove.len() > 1 {
        let zones: BTreeSet<Zone> = tokens_to_remove.iter().map(|(_, zone, _)| *zone).collect();
        let position: BTreeMap<ObjectId, usize> = zones
            .into_iter()
            .flat_map(|zone| super::targeting::zone_object_ids(state, zone))
            .enumerate()
            .map(|(index, id)| (id, index))
            .collect();
        tokens_to_remove.sort_by_key(|(id, _, _)| (position.get(id).copied(), *id));
    }

    for (obj_id, zone, owner) in tokens_to_remove {
        // CR 704.5d: Token ceases to exist — not a zone change, no event emitted.
        // Ceasing to exist is distinct from exile (CR 400.7); the frontend detects
        // removal via state diffs. No "whenever exiled" trigger should fire.
        zones::cease_object(state, obj_id, zone, owner);
        *any_performed = true;
    }
}

/// CR 301.5 / CR 301.6: The permanent core type(s) a non-Aura attacher's
/// subtypes structurally require its host to have. An Equipment "can't
/// legally be attached to anything that isn't a creature" (CR 301.5); a
/// Fortification "can't legally be attached to an object that isn't a land"
/// (CR 301.6, the land analog of CR 301.5). Unlike an Aura's per-card
/// `Keyword::Enchant` filter, this requirement is fixed by the subtype
/// itself — every Equipment requires a creature host and every Fortification
/// requires a land host, with no Oracle-text exception to either.
///
/// Each matching subtype contributes its own requirement independently —
/// not a single either/or choice — so a (no current Oracle precedent, but
/// rule-text-legal) card with both subtypes requires a host that is BOTH a
/// creature AND a land (e.g. an animated land-creature), per CR 301.5 +
/// CR 301.6 applying simultaneously. A card with neither subtype (or only
/// the Aura subtype, whose requirement is carried by `Keyword::Enchant`
/// instead) returns no requirements, and the caller's `all()` check is
/// vacuously satisfied.
fn required_attachment_host_core_types(
    attacher: &crate::game::game_object::GameObject,
) -> impl Iterator<Item = CoreType> + '_ {
    attacher
        .card_types
        .subtypes
        .iter()
        .filter_map(|s| match s.as_str() {
            "Equipment" => Some(CoreType::Creature),
            "Fortification" => Some(CoreType::Land),
            _ => None,
        })
}

/// CR 303.4c: An Aura is enchanting an illegal object or player when its
/// enchant ability (and other applicable effects) does not admit the host.
/// The Aura's `Keyword::Enchant(filter)` is the single authority — exactly
/// the same `matches_target_filter` predicate the cast-time path
/// (`game/casting.rs` Aura branch) uses to enumerate legal targets, so
/// cast-legality and SBA-legality cannot drift.
///
/// CR 702.5a: When the Enchant filter does not name a non-battlefield zone
/// (every standard Aura: Pacifism, Rancor, etc.), legality additionally
/// requires the host to be on the battlefield — this is the implicit "an
/// Aura attached to X" zone constraint from the rule's printed wording.
/// When the filter explicitly names a zone (CR 303.4a — Animate Dead,
/// Spellweaver Volute, Don't Worry About It), that zone IS the legal host
/// zone and the battlefield default is suspended.
///
/// CR 301.5 / CR 301.6: Equipment and Fortification carry no
/// `Keyword::Enchant`, so legality reduces to the printed "on the
/// battlefield" requirement plus the host-type check from
/// `required_attachment_host_core_types`.
pub(crate) fn is_valid_attachment_target(
    state: &GameState,
    attacher_id: crate::types::identifiers::ObjectId,
    target_id: crate::types::identifiers::ObjectId,
) -> bool {
    let Some(attacher) = state.objects.get(&attacher_id) else {
        return false;
    };
    is_valid_attachment_target_for_attacher(state, attacher_id, attacher, target_id)
}

/// [`is_valid_attachment_target`] against an explicitly supplied attacher:
/// the same verdict for a token that does not exist yet, judged from its
/// projected characteristics. The boon "one of them" offer path
/// (`effects::token::boon_host_passes_projected_legality`) calls this with
/// its synthetic Role projection so the offer-time verdict runs the COMPLETE
/// authority — protection/prohibition, the Enchant filter, and the zone gate
/// — instead of the protection/prohibition subset, and so offer-time and
/// entry-time legality cannot drift.
///
/// Verdict-identical to [`is_valid_attachment_target`] when `attacher` is the
/// object stored under `attacher_id`: `attachment_illegality` IS the
/// projected resolver fed `state.objects.get(&attacher_id)`.
pub(crate) fn is_valid_attachment_target_for_attacher(
    state: &GameState,
    attacher_id: crate::types::identifiers::ObjectId,
    attacher: &crate::game::game_object::GameObject,
    target_id: crate::types::identifiers::ObjectId,
) -> bool {
    let Some(target) = state.objects.get(&target_id) else {
        return false;
    };
    // CR 704.5m: An Aura attached to an illegal object is put into its owner's
    // graveyard.
    // CR 704.5n: Equipment attached to an illegal permanent becomes unattached.
    // Protection acquired by the host, or a prohibition static, makes the host
    // an illegal attachment target even though the Enchant filter / zone below
    // may still match.
    if crate::game::effects::attach::attachment_illegality_projected(
        state,
        attacher_id,
        Some(attacher),
        target_id,
    )
    .is_some()
    {
        return false;
    }
    let enchant_filter = attacher.keywords.iter().find_map(|k| match k {
        crate::types::keywords::Keyword::Enchant(f) => Some(f),
        _ => None,
    });
    let Some(filter) = enchant_filter else {
        // Equipment / Fortification (non-Enchant attacher): the battlefield
        // is a legal host, AND CR 301.5 / CR 301.6 each require the host to
        // actually be of the matching permanent type — "An Equipment ...
        // can't legally be attached to anything that isn't a creature" /
        // "A Fortification ... can't legally be attached to an object that
        // isn't a land." Unlike Auras (whose host filter is the per-card
        // `Keyword::Enchant`), this constraint is structural to the subtype
        // itself, so it is checked here rather than via a per-card filter —
        // this re-check fires regardless of how the illegal attachment was
        // produced (the host changed type after attaching, a buggy effect,
        // etc.), not just at initial Equip/Fortify activation.
        return target.zone == Zone::Battlefield
            && required_attachment_host_core_types(attacher)
                .all(|core_type| target.card_types.core_types.contains(&core_type));
    };

    // CR 702.5a battlefield default: if the filter does not opt into a
    // non-battlefield zone via `FilterProp::InZone`, the host must be on the
    // battlefield. Mirrors the cast-time `extract_explicit_zones` branch in
    // `game::targeting::find_legal_targets`.
    let allowed_zones = crate::game::targeting::extract_explicit_zones(filter);
    if allowed_zones.is_empty() {
        if target.zone != Zone::Battlefield {
            return false;
        }
    } else if !allowed_zones.contains(&target.zone) {
        return false;
    }

    let ctx = crate::game::filter::FilterContext::from_source_with_controller(
        attacher_id,
        attacher.controller,
    );
    crate::game::filter::matches_target_filter(state, target_id, filter, &ctx)
}

/// CR 704.5t: If a player's venture marker is on the bottommost room of a dungeon card,
/// and that dungeon card isn't the source of a room ability that has triggered but not yet
/// left the stack, the dungeon card's owner removes it from the game.
fn check_dungeon_completion(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    any_performed: &mut bool,
) {
    use crate::game::dungeon::{dungeon_sentinel_id, is_bottommost};

    // Collect players whose dungeons need completing.
    let to_complete: Vec<(
        crate::types::player::PlayerId,
        crate::game::dungeon::DungeonId,
    )> = state
        .dungeon_progress
        .iter()
        .filter_map(|(&player, progress)| {
            let dungeon_id = progress.current_dungeon?;
            if !is_bottommost(dungeon_id, progress.current_room) {
                return None;
            }
            // Check if any room ability from this dungeon is on the stack.
            let sentinel = dungeon_sentinel_id(player);
            let has_room_on_stack = state.stack.iter().any(|entry| entry.source_id == sentinel);
            if has_room_on_stack {
                return None;
            }
            Some((player, dungeon_id))
        })
        .collect();

    for (player, dungeon_id) in to_complete {
        crate::game::effects::venture::complete_dungeon(state, player, dungeon_id, events);
        *any_performed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::parser::oracle_static::parse_static_line;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, ChosenAttribute, Effect, ReplacementDefinition,
        ResolvedAbility, TargetFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::custom_format::{test_rules_with_legacy, LegacyRuleSet, LegendRuleScope};
    use crate::types::format::FormatConfig;
    use crate::types::game_state::{CastingVariant, StackEntry, StackEntryKind, ZoneDeparture};
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::proposed_event::DrawEventStage;
    use crate::types::replacements::ReplacementEvent;
    use crate::types::statics::StaticModeKind;

    fn setup() -> GameState {
        GameState::new_two_player(42)
    }

    fn player_losses_in(events: &[GameEvent]) -> Vec<(PlayerId, BTreeSet<LossReason>)> {
        events
            .iter()
            .filter_map(|event| match event {
                GameEvent::PlayerLost { player_id, reasons } => Some((*player_id, reasons.clone())),
                _ => None,
            })
            .collect()
    }

    /// Convert a fresh battlefield object into a zero-defense battle for the
    /// CR 704.5v/w waiting-batch tests below. `siege` selects whether it gets
    /// the Siege battle type.
    fn make_zero_defense_battle(
        state: &mut GameState,
        id: ObjectId,
        protector: PlayerId,
        siege: bool,
    ) {
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.clear();
        obj.card_types.core_types.push(CoreType::Battle);
        if siege {
            obj.card_types.subtypes = vec!["Siege".to_string()];
            obj.chosen_attributes
                .push(ChosenAttribute::Player(protector));
        }
        obj.set_defense(Some(0));
        obj.base_defense = Some(0);
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Defense, 0);
    }

    fn waiting_batch_for(
        source: ObjectId,
        controller: PlayerId,
    ) -> Vec<crate::game::triggers::PendingTriggerContext> {
        let ability = ResolvedAbility::new(
            Effect::unimplemented("battle trigger", "this battle's own trigger"),
            vec![],
            source,
            controller,
        );
        vec![crate::game::triggers::PendingTriggerContext::single(
            crate::game::triggers::PendingTrigger::ordinary(
                source,
                controller,
                None,
                Box::new(ability),
                0,
            ),
        )]
    }

    /// CR 702.158b keep-condition, waiting-batch half: an ability waiting to
    /// be put on the stack whose source has space sculptor keeps designations
    /// live. Pins the batch threading: the pass's `waiting` must reach
    /// liveness (never `&[]`).
    #[test]
    fn space_sculptor_liveness_reads_waiting_batch_sources() {
        use crate::types::keywords::Keyword;

        let mut state = setup();
        // Departed sculptor source: nothing on the battlefield, so only the
        // batch can keep liveness.
        let sculptor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Space Beleren".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&sculptor)
            .unwrap()
            .keywords
            .push(Keyword::SpaceSculptor);
        let plain = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Plain".to_string(),
            Zone::Graveyard,
        );

        let batch = waiting_batch_for(sculptor, PlayerId(0));
        assert!(
            space_sculptor_is_live(&state, &batch),
            "a waiting trigger from a sculptor source keeps designations live"
        );
        let plain_batch = waiting_batch_for(plain, PlayerId(0));
        assert!(
            !space_sculptor_is_live(&state, &plain_batch),
            "a waiting trigger from a non-sculptor source keeps nothing live"
        );
        let empty: Vec<crate::game::triggers::PendingTriggerContext> = Vec::new();
        assert!(
            !space_sculptor_is_live(&state, &empty),
            "no batch, no stack, no battlefield sculptor: not live"
        );
    }

    /// CR 702.158b + CR 113.7a: the resolving stack entry's source counts
    /// toward liveness. Through the public pass this state pauses SBAs, so
    /// only a direct call can pin the resolving slot.
    #[test]
    fn space_sculptor_liveness_reads_resolving_stack_entry() {
        use crate::types::keywords::Keyword;

        let mut state = setup();
        let sculptor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Space Beleren".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&sculptor)
            .unwrap()
            .keywords
            .push(Keyword::SpaceSculptor);

        let ability = ResolvedAbility::new(
            Effect::unimplemented("loyalty", "this sculptor's own ability"),
            vec![],
            sculptor,
            PlayerId(0),
        );
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(901),
            source_id: sculptor,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: sculptor,
                ability: Box::new(ability),
            },
        });
        assert!(
            space_sculptor_is_live(&state, &[]),
            "a resolving ability from a sculptor source keeps designations live"
        );

        // CR 112.1: a resolving spell is a card on the stack, not an ability.
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(902),
            source_id: sculptor,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        assert!(
            !space_sculptor_is_live(&state, &[]),
            "a resolving spell keeps nothing live even from a sculptor card"
        );
    }

    /// CR 702.158b wipe bookkeeping (F4g): `any_performed` flips iff the wipe
    /// cleared >= 1 designation. A pass with no designations anywhere is a
    /// silent no-op (the fast path skips the liveness scan); a pass that
    /// clears a designation reports performed.
    #[test]
    fn sector_wipe_any_performed_iff_designation_cleared() {
        use crate::types::sector::Sector;

        let empty_batch: Vec<crate::game::triggers::PendingTriggerContext> = Vec::new();

        // No designations anywhere: silent no-op, `any_performed` untouched.
        let mut state = setup();
        let plain = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Plain".to_string(),
            Zone::Battlefield,
        );
        let snapshot = vec![plain];
        let mut events = Vec::new();
        let mut any_performed = false;
        check_sector_designation_wipe(
            &mut state,
            &mut events,
            &mut any_performed,
            &snapshot,
            &empty_batch,
        );
        assert!(
            !any_performed,
            "a wipe that clears nothing must leave any_performed untouched"
        );

        // One designation, no live sculptor: cleared and reported.
        let mut state = setup();
        let sectored = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Sectoid".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&sectored).unwrap().sector = Some(Sector::Alpha);
        let snapshot = vec![sectored];
        let mut events = Vec::new();
        let mut any_performed = false;
        check_sector_designation_wipe(
            &mut state,
            &mut events,
            &mut any_performed,
            &snapshot,
            &empty_batch,
        );
        assert!(
            any_performed,
            "a wipe that clears a designation must set any_performed"
        );
        assert!(
            state.objects.get(&sectored).unwrap().sector.is_none(),
            "guard: the designation was really cleared"
        );
    }

    /// CR 704.5v: a Siege with defense 0 is spared while its own victory
    /// trigger has triggered but not yet left the stack, even when that
    /// trigger is only waiting in the caller's batch (CR 510.3a combat
    /// damage) and not yet placed on the stack (CR 603.3).
    #[test]
    fn zero_defense_siege_survives_its_own_waiting_trigger() {
        let mut state = setup();
        let controller = PlayerId(0);
        let id = create_object(
            &mut state,
            CardId(9001),
            controller,
            "Test Siege".to_string(),
            Zone::Battlefield,
        );
        make_zero_defense_battle(&mut state, id, PlayerId(1), true);
        let waiting = waiting_batch_for(id, controller);

        let mut events = Vec::new();
        check_state_based_actions_with_waiting_triggers(&mut state, &mut events, &waiting);

        assert_eq!(
            state.objects[&id].zone,
            Zone::Battlefield,
            "CR 704.5v: a Siege with defense 0 is spared while its own ability \
             has triggered but not yet left the stack (on the stack or in the \
             caller's waiting batch)"
        );
    }

    /// CR 704.5w: a non-Siege battle with defense 0 has no trigger-on-stack
    /// deferral — it dies even while an ability of its own waits in the
    /// caller's batch.
    #[test]
    fn zero_defense_non_siege_battle_dies_with_its_own_waiting_trigger() {
        let mut state = setup();
        let controller = PlayerId(0);
        let id = create_object(
            &mut state,
            CardId(9002),
            controller,
            "Test Battle".to_string(),
            Zone::Battlefield,
        );
        make_zero_defense_battle(&mut state, id, PlayerId(1), false);
        let waiting = waiting_batch_for(id, controller);

        let mut events = Vec::new();
        check_state_based_actions_with_waiting_triggers(&mut state, &mut events, &waiting);

        assert_eq!(
            state.objects[&id].zone,
            Zone::Graveyard,
            "CR 704.5w: a non-Siege battle has no trigger-on-stack deferral"
        );
    }

    /// CR 704.5v: a waiting trigger from a different source does not spare a
    /// Siege — the deferral is keyed by the triggered ability's source
    /// `ObjectId`, not by incarnation or battle type alone.
    #[test]
    fn zero_defense_siege_dies_with_another_sources_waiting_trigger() {
        let mut state = setup();
        let controller = PlayerId(0);
        let id = create_object(
            &mut state,
            CardId(9003),
            controller,
            "Test Siege".to_string(),
            Zone::Battlefield,
        );
        make_zero_defense_battle(&mut state, id, PlayerId(1), true);
        let other_source = create_object(
            &mut state,
            CardId(9004),
            controller,
            "Other Creature".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&other_source).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
        }
        let waiting = waiting_batch_for(other_source, controller);

        let mut events = Vec::new();
        check_state_based_actions_with_waiting_triggers(&mut state, &mut events, &waiting);

        assert_eq!(
            state.objects[&id].zone,
            Zone::Graveyard,
            "CR 704.5v: only the Siege's own waiting ability defers its death"
        );
    }

    /// CR 704.5v: a Siege whose own trigger is parked in the deferred queue
    /// has triggered but not yet left the stack.
    #[test]
    fn zero_defense_siege_survives_its_own_queued_trigger() {
        for queued in [true, false] {
            let mut state = setup();
            let controller = PlayerId(0);
            let id = create_object(
                &mut state,
                CardId(9005),
                controller,
                "Test Siege".to_string(),
                Zone::Battlefield,
            );
            make_zero_defense_battle(&mut state, id, PlayerId(1), true);
            if queued {
                state.deferred_triggers =
                    crate::types::game_state::DeferredTriggerQueue::from_contexts_for_tests(
                        waiting_batch_for(id, controller),
                    );
            }

            let mut events = Vec::new();
            check_state_based_actions(&mut state, &mut events);

            let expected = if queued {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            };
            assert_eq!(state.objects[&id].zone, expected, "queued={queued}");
        }
    }

    /// CR 704.4 + CR 903.9a: a check run directly (the sandbox's) while a
    /// resolution is paused on an opponent's prompt (Fandaniel, Telophoroi
    /// Ascian's "each opponent may sacrifice a nontoken creature" fan-out with
    /// P2 still to answer). The dying player loses, but the commander-zone
    /// choice for the sacrificed commander must wait for the priority-gated
    /// pass after the resolution completes — issuing it now overwrites the
    /// paused prompt and orphans the resolution carrier (ai-duel commander
    /// suite seed 30777 aborted in `start_next_turn`).
    #[test]
    fn paused_resolution_defers_commander_zone_choice_until_resolution_completes() {
        use crate::types::resolution::OptionalEffectFrame;

        let mut state = GameState::new(FormatConfig::commander(), 4, 42);
        state.active_player = PlayerId(0);
        let source = create_object(
            &mut state,
            CardId(9),
            PlayerId(0),
            "Fan-out source".to_string(),
            Zone::Battlefield,
        );
        let commander = create_object(
            &mut state,
            CardId(339),
            PlayerId(3),
            "Sacrificed commander".to_string(),
            Zone::Graveyard,
        );
        state.objects.get_mut(&commander).unwrap().is_commander = true;
        state.players[1].life = 0;

        let ability = ResolvedAbility::new(Effect::NoOp, Vec::new(), source, PlayerId(0));
        crate::game::stack::begin_resolving_stack_entry(
            &mut state,
            StackEntry {
                id: ObjectId(394),
                source_id: source,
                controller: PlayerId(0),
                kind: StackEntryKind::ActivatedAbility {
                    source_id: source,
                    ability: Box::new(ability.clone()),
                },
            },
            None,
        )
        .expect("the fixture begins with no carrier installed");
        state.push_optional_effect_frame(OptionalEffectFrame {
            completed_look: Default::default(),
            parked_poll: None,
            ability: Box::new(ability),
            trigger_event: None,
            trigger_events: Vec::new(),
            trigger_match_count: None,
            damage_total: None,
            return_result_occurrence: None,
            replacement_action: None,
            prompt_owner: crate::types::OptionalEffectPromptOwner::Frame,
        });
        let paused_prompt = WaitingFor::OptionalEffectChoice {
            player: PlayerId(2),
            decision_subject_id: None,
            source_id: source,
            source_display_name: Default::default(),
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };
        state.waiting_for = paused_prompt.clone();

        let mut events = Vec::new();
        assert!(has_pending_player_loss_sba(&state, None));
        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[1].is_eliminated, "CR 704.5a still fires");
        assert_eq!(
            state.waiting_for, paused_prompt,
            "the paused resolution prompt must survive the direct check"
        );
        assert!(state.resolving_stack_entry.is_some());
        assert_eq!(state.resolution_stack.len(), 1);

        // The resolution completes; the ordinary priority-gated pass now offers
        // the deferred CR 903.9a choice to the commander's owner.
        let _ = state
            .take_active_optional_effect_frame()
            .expect("frame is not buried")
            .expect("frame is present");
        crate::game::stack::finish_resolving_stack_entry(
            &mut state,
            crate::game::lifecycle::DelayedTerminalDisposition::Resolved,
        );
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        check_state_based_actions(&mut state, &mut events);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::CommanderZoneChoice {
                player: PlayerId(3),
                commander_id,
                current_zone: Zone::Graveyard,
            } if commander_id == commander
        ));
    }

    fn create_creature(
        state: &mut GameState,
        card_id: CardId,
        owner: PlayerId,
        name: &str,
        power: i32,
        toughness: i32,
    ) -> ObjectId {
        let id = create_object(state, card_id, owner, name.to_string(), Zone::Battlefield);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(power));
        obj.set_toughness(Some(toughness));
        obj.entered_battlefield_turn = Some(state.turn_number);
        id
    }

    /// CR 301.6: a land permanent — the legal host class for Fortification,
    /// the direct analog of `create_creature` for Equipment tests below.
    fn create_land(
        state: &mut GameState,
        card_id: CardId,
        owner: PlayerId,
        name: &str,
    ) -> ObjectId {
        let id = create_object(state, card_id, owner, name.to_string(), Zone::Battlefield);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        id
    }

    /// CR 301.6: a Fortification artifact, the direct analog of the
    /// `create_object` + `CoreType::Artifact` + `"Equipment"` subtype pattern
    /// used throughout the Equipment SBA tests below.
    fn create_fortification(
        state: &mut GameState,
        card_id: CardId,
        owner: PlayerId,
        name: &str,
    ) -> ObjectId {
        let id = create_object(state, card_id, owner, name.to_string(), Zone::Battlefield);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.card_types.subtypes.push("Fortification".to_string());
        id
    }

    // --- 2-player SBA tests (backward compatible) ---

    #[test]
    fn sba_zero_life_player_loses() {
        let mut state = setup();
        state.players[0].life = 0;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            }
        ));
        assert_eq!(
            player_losses_in(&events),
            [(PlayerId(0), BTreeSet::from([LossReason::LifeTotal]))]
        );
    }

    /// CR 704.3: one check finding a player at 0 life with ten poison counters
    /// records both reasons on one `PlayerLost`.
    #[test]
    fn sba_zero_life_and_ten_poison_records_both_reasons() {
        let mut state = setup();
        state.players[0].life = 0;
        state.players[0].poison_counters = 10;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert_eq!(
            player_losses_in(&events),
            [(
                PlayerId(0),
                BTreeSet::from([LossReason::LifeTotal, LossReason::Poison])
            )]
        );
    }

    #[test]
    fn sba_negative_life_player_loses() {
        let mut state = setup();
        state.players[1].life = -5;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));
    }

    #[test]
    fn sba_zero_toughness_creature_dies() {
        let mut state = setup();
        let id = create_creature(&mut state, CardId(1), PlayerId(0), "Weakling", 1, 0);
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(!state.battlefield.contains(&id));
        assert!(state.players[0].graveyard.contains(&id));
    }

    /// C7 discriminating test (CR 704.5f + CR 614.6): a zero-toughness death is a
    /// "leaves the battlefield" event, so a `Moved` graveyard→exile redirect
    /// (Rest in Peace / Leyline of the Void) must apply — the creature is exiled,
    /// not put into the graveyard. The old bare `zones::move_to_zone` skipped the
    /// consult and the creature landed in the graveyard.
    #[test]
    fn sba_zero_toughness_death_consults_rest_in_peace_and_exiles() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, Effect, ReplacementDefinition,
        };
        use crate::types::replacements::ReplacementEvent;

        let mut state = setup();
        let creature = create_creature(&mut state, CardId(1), PlayerId(0), "Weakling", 1, 0);

        // Rest in Peace permanent hosting a graveyard→exile Moved redirect.
        let rip = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Rest in Peace".to_string(),
            Zone::Battlefield,
        );
        let redirect = ReplacementDefinition::new(ReplacementEvent::Moved)
            .destination_zone(Zone::Graveyard)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    destination: Zone::Exile,
                    origin: None,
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
            ))
            .description("Rest in Peace".to_string());
        state
            .objects
            .get_mut(&rip)
            .unwrap()
            .replacement_definitions
            .push(redirect);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // CR 614.6: redirected to exile, never reaching the graveyard.
        assert!(
            state.exile.contains(&creature),
            "zero-toughness death must be redirected to exile by RIP"
        );
        assert!(!state.players[0].graveyard.contains(&creature));
        assert!(!state.battlefield.contains(&creature));
    }

    /// Fix-1 discriminating test (CR 614.1c): a self-scoped as-enters
    /// replacement ("~ enters with a +1/+1 counter on it") is definitionally
    /// battlefield-ENTRY-scoped — it must NOT match the permanent's own
    /// battlefield DEPARTURE. Pre-fix the parsed def carried no
    /// `destination_zone`, so an SBA death folded the counter into the
    /// ZoneChange and `deliver_replaced_zone_change`'s non-battlefield arm
    /// applied phantom counters (+ CounterAdded events) to the corpse in the
    /// graveyard.
    #[test]
    fn sba_death_does_not_apply_own_enters_with_counter_replacement() {
        let mut state = setup();
        let creature = create_creature(&mut state, CardId(1), PlayerId(0), "Giada", 1, 0);
        let def = crate::parser::oracle_replacement::parse_replacement_line(
            "Giada, Font of Hope enters with a +1/+1 counter on it.",
            "Giada, Font of Hope",
        )
        .expect("enters-with-counter must parse to a replacement");
        assert_eq!(
            def.event,
            crate::types::replacements::ReplacementEvent::Moved
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .replacement_definitions
            .push(def);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.players[0].graveyard.contains(&creature),
            "zero-toughness creature dies normally"
        );
        assert!(
            !matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "an as-enters replacement must not prompt on the permanent's own death"
        );
        assert_eq!(
            state.objects[&creature]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            0,
            "no phantom +1/+1 counters on the corpse — the as-enters def must not match a departure"
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::CounterAdded { object_id, .. } if *object_id == creature
            )),
            "no CounterAdded event for the departed card"
        );
    }

    /// Fix-1 discriminating test (CR 614.1c + CR 616.1): under a SINGLE Rest in
    /// Peace, an SBA death must apply exactly one replacement (the
    /// graveyard→exile redirect) with NO CR 616.1 ordering prompt — pre-fix the
    /// dying creature's own as-enters def was a second spurious candidate on its
    /// own departure (prompt and/or phantom counters on the exiled card).
    #[test]
    fn sba_death_under_single_rip_exiles_directly_no_prompt_no_counters() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, Effect, ReplacementDefinition,
        };
        use crate::types::replacements::ReplacementEvent;

        let mut state = setup();
        let creature = create_creature(&mut state, CardId(1), PlayerId(0), "Giada", 1, 0);
        let own_def = crate::parser::oracle_replacement::parse_replacement_line(
            "Giada, Font of Hope enters with a +1/+1 counter on it.",
            "Giada, Font of Hope",
        )
        .expect("enters-with-counter must parse to a replacement");
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .replacement_definitions
            .push(own_def);

        let rip = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Rest in Peace".to_string(),
            Zone::Battlefield,
        );
        let redirect = ReplacementDefinition::new(ReplacementEvent::Moved)
            .destination_zone(Zone::Graveyard)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    destination: Zone::Exile,
                    origin: None,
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
            ))
            .description("Rest in Peace".to_string());
        state
            .objects
            .get_mut(&rip)
            .unwrap()
            .replacement_definitions
            .push(redirect);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "single applicable replacement (RIP) — no CR 616.1 ordering prompt"
        );
        assert!(
            state.exile.contains(&creature),
            "RIP redirects the death to exile in one pass"
        );
        assert_eq!(
            state.objects[&creature]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            0,
            "no phantom +1/+1 counters on the exiled card"
        );
    }

    #[test]
    fn sba_lethal_damage_creature_dies() {
        let mut state = setup();
        let id = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        state.objects.get_mut(&id).unwrap().set_damage_marked(2);
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(!state.battlefield.contains(&id));
        assert!(state.players[0].graveyard.contains(&id));
    }

    #[test]
    fn sba_healthy_creature_survives() {
        let mut state = setup();
        let id = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        state.objects.get_mut(&id).unwrap().set_damage_marked(1);
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(state.battlefield.contains(&id));
    }

    #[test]
    fn sba_legend_rule_presents_choice() {
        let mut state = setup();
        state.turn_number = 1;
        let id1 = create_creature(&mut state, CardId(1), PlayerId(0), "Thalia", 2, 1);
        state
            .objects
            .get_mut(&id1)
            .unwrap()
            .card_types
            .supertypes
            .push(Supertype::Legendary);
        state
            .objects
            .get_mut(&id1)
            .unwrap()
            .entered_battlefield_turn = Some(1);

        state.turn_number = 2;
        let id2 = create_creature(&mut state, CardId(2), PlayerId(0), "Thalia", 2, 1);
        state
            .objects
            .get_mut(&id2)
            .unwrap()
            .card_types
            .supertypes
            .push(Supertype::Legendary);
        state
            .objects
            .get_mut(&id2)
            .unwrap()
            .entered_battlefield_turn = Some(2);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // CR 704.5j: SBA pauses and presents a choice — both still on battlefield
        assert!(state.battlefield.contains(&id1));
        assert!(state.battlefield.contains(&id2));
        match &state.waiting_for {
            WaitingFor::ChooseLegend {
                player,
                legend_name,
                candidates,
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(legend_name, "Thalia");
                assert!(candidates.contains(&id1));
                assert!(candidates.contains(&id2));
            }
            other => panic!("Expected ChooseLegend, got {:?}", other),
        }
    }

    #[test]
    fn sba_legend_rule_presents_groups_in_deterministic_name_order() {
        // Issue #4878: `check_legend_rule` used to group same-name legendaries
        // into a `std::collections::HashMap<String, Vec<ObjectId>>` (default
        // RandomState) and present the FIRST group encountered during hash
        // iteration — process-random order, not a function of game state.
        // With two independently-duplicated legend names controlled by the
        // same player, the BTreeMap fix must always present the
        // alphabetically-first name first, deterministically, regardless of
        // insertion order.
        let mut state = setup();
        // Insert the alphabetically-LATER name's duplicates first, so a
        // naive insertion-order-preserving container (or a lucky HashMap
        // iteration) would be tempted to present "Zeppelin Twins" first —
        // only a genuine sort-by-name fixes this.
        add_legendary(&mut state, CardId(1), PlayerId(0), "Zeppelin Twins", 1);
        add_legendary(&mut state, CardId(2), PlayerId(0), "Zeppelin Twins", 2);
        add_legendary(&mut state, CardId(3), PlayerId(0), "Aardvark Sentinel", 1);
        add_legendary(&mut state, CardId(4), PlayerId(0), "Aardvark Sentinel", 2);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        match &state.waiting_for {
            WaitingFor::ChooseLegend { legend_name, .. } => {
                assert_eq!(
                    legend_name, "Aardvark Sentinel",
                    "the alphabetically-first duplicated legend name must be presented \
                     first, deterministically — got {legend_name:?}"
                );
            }
            other => panic!("Expected ChooseLegend, got {:?}", other),
        }
    }

    #[test]
    fn sba_legend_rule_without_exemption_avoids_static_full_scan() {
        let mut state = setup();
        let id1 = create_creature(&mut state, CardId(1), PlayerId(0), "Thalia", 2, 1);
        state
            .objects
            .get_mut(&id1)
            .unwrap()
            .card_types
            .supertypes
            .push(Supertype::Legendary);
        let id2 = create_creature(&mut state, CardId(2), PlayerId(0), "Thalia", 2, 1);
        state
            .objects
            .get_mut(&id2)
            .unwrap()
            .card_types
            .supertypes
            .push(Supertype::Legendary);
        let id3 = create_creature(&mut state, CardId(3), PlayerId(0), "Thalia", 2, 1);
        state
            .objects
            .get_mut(&id3)
            .unwrap()
            .card_types
            .supertypes
            .push(Supertype::Legendary);

        crate::game::perf_counters::reset();
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(matches!(state.waiting_for, WaitingFor::ChooseLegend { .. }));
        assert_eq!(
            crate::game::perf_counters::snapshot().legend_rule_mode_gate_scans,
            1,
            "legend-rule SBA must compute the RuleModExemption {{ action: LegendRule }} mode gate once before testing multiple legendary permanents"
        );
        assert_eq!(
            crate::game::perf_counters::snapshot().static_full_scans,
            0,
            "absent RuleModExemption {{ action: LegendRule }} statics must skip the exact check_static_ability scan"
        );
    }

    /// CR 704.5k: the world rule needs `world_acquisition_timestamp` only for
    /// permanents that actually HAVE the world supertype. On a board with none —
    /// which is almost every board — its cost must not scale with the board.
    ///
    /// `bool::then_some` takes a VALUE, so the eager form evaluated the timestamp
    /// for every permanent before the `contains(&Supertype::World)` result was
    /// consulted. For a non-printed-world object that call falls past its fast
    /// path into `layers::collect_shared_active_continuous_effects`, which walks
    /// every static-effect source and allocates a fresh Vec of the whole board's
    /// effects — so a world-free board paid one full effect collection PER
    /// PERMANENT on every SBA pass. The CR 704.5k arity gate (`worlds.len() < 2`)
    /// sits after that cost and so could not prevent it.
    ///
    /// This matters well beyond the world rule: `check_state_based_actions` runs
    /// on every priority grant, after every stack resolution, in the combat-damage
    /// loop, and inside every simulated candidate action.
    ///
    /// The assertion is board-size INDEPENDENCE rather than a fixed count: SBA
    /// legitimately gathers effects a small constant number of times for other
    /// reasons, and pinning that constant would make this test a tripwire for
    /// unrelated work. Growth with `n` is the defect.
    ///
    /// Revert-failing: restore `.then_some(...)` in place of `.then(|| ...)` and
    /// each count becomes `board size + k` — 10 and 34 today, for SBA's constant
    /// `k` of 2 — because the eager form gathers once more per permanent on top
    /// of that constant. The equality below is what breaks, not the constant.
    #[test]
    fn sba_world_rule_cost_is_independent_of_board_size_when_no_world_is_present() {
        fn collections_for(n: u64) -> (usize, usize) {
            let mut state = setup();
            for i in 1..=n {
                create_creature(&mut state, CardId(i), PlayerId(0), "Rat", 1, 1);
            }
            assert!(
                state
                    .battlefield
                    .iter()
                    .filter_map(|id| state.objects.get(id))
                    .all(|o| !o.card_types.supertypes.contains(&Supertype::World)),
                "reach-guard: the fixture must contain no world permanent, or this \
                 proves nothing about the zero-world path"
            );

            crate::game::layers::reset_active_effect_collection_count();
            let mut events = Vec::new();
            check_state_based_actions(&mut state, &mut events);
            (
                state.battlefield.len(),
                crate::game::layers::active_effect_collection_count(),
            )
        }

        let (small_board, small) = collections_for(8);
        let (large_board, large) = collections_for(32);

        // The board sizes are load-bearing in the PASSING direction too. Without
        // these, a fixture that silently stopped creating permanents would leave
        // `0 == 0` and the tripwire would be disarmed rather than failing.
        assert_eq!(small_board, 8, "fixture must place 8 permanents");
        assert_eq!(large_board, 32, "fixture must place 32 permanents");
        // ...and the counter must actually be reaching the code under test. Pins
        // k >= 1 without pinning k == 2, so this stays independent of how many
        // times SBA legitimately gathers.
        assert!(
            small > 0,
            "SBA must gather continuous effects at least once, or the counter is \
             no longer instrumenting the path this test measures"
        );

        assert_eq!(
            small, large,
            "gathering continuous effects during SBA must not scale with the \
             battlefield on a world-free board: {small_board} permanents gathered \
             {small}, {large_board} gathered {large}"
        );
    }

    #[test]
    fn sba_unattached_aura_goes_to_graveyard() {
        let mut state = setup();
        // Create an Aura attached to a nonexistent object
        let aura_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Pacifism".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&aura_id).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Aura".to_string());
        obj.attached_to = Some(ObjectId(999).into()); // nonexistent target

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(!state.battlefield.contains(&aura_id));
        assert!(state.players[0].graveyard.contains(&aura_id));
    }

    /// CR 303.4c + CR 702.5a: "Enchant creature with another Aura attached to
    /// it" is rechecked after the Aura resolves. The Aura itself cannot satisfy
    /// "another" once it is attached to the host.
    #[test]
    fn sba_another_aura_enchant_filter_excludes_source_attachment() {
        use crate::types::ability::{AttachmentKind, FilterProp, TargetFilter, TypedFilter};
        use crate::types::keywords::Keyword;

        let mut state = setup();
        let host = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);

        let first_aura = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Rancor".to_string(),
            Zone::Battlefield,
        );
        {
            let aura = state.objects.get_mut(&first_aura).unwrap();
            aura.card_types.core_types.push(CoreType::Enchantment);
            aura.card_types.subtypes.push("Aura".to_string());
            aura.attached_to = Some(host.into());
        }

        let daybreak = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Daybreak Coronet".to_string(),
            Zone::Battlefield,
        );
        {
            let aura = state.objects.get_mut(&daybreak).unwrap();
            aura.card_types.core_types.push(CoreType::Enchantment);
            aura.card_types.subtypes.push("Aura".to_string());
            aura.keywords.push(Keyword::Enchant(TargetFilter::Typed(
                TypedFilter::creature().properties(vec![FilterProp::HasAttachment {
                    kind: AttachmentKind::Aura,
                    controller: None,
                    exclude_source: crate::types::ability::SourceExclusion::Exclude,
                }]),
            )));
            aura.attached_to = Some(host.into());
        }
        state
            .objects
            .get_mut(&host)
            .unwrap()
            .attachments
            .extend([first_aura, daybreak]);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        assert!(
            state.battlefield.contains(&daybreak),
            "Daybreak-style Aura should remain legal while another Aura is attached"
        );

        state.objects.get_mut(&first_aura).unwrap().attached_to = None;
        state
            .objects
            .get_mut(&host)
            .unwrap()
            .attachments
            .retain(|id| *id != first_aura);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !state.battlefield.contains(&daybreak),
            "Daybreak-style Aura must not count itself as the required other Aura"
        );
        assert!(state.players[0].graveyard.contains(&daybreak));
    }

    /// Issue #537 SBA SHAPE test (5d) — **explicitly labeled SHAPE**: this
    /// test constructs the post-resolution state by hand (Aura on battlefield
    /// attached to a graveyard creature) and asserts the SBA helper accepts
    /// it. It does NOT drive the cast → resolve pipeline; see
    /// `sba_animate_dead_pipeline_aura_survives_after_etb` for the runtime
    /// sibling.
    ///
    /// CR 303.4c: SBA legality is defined by the Aura's enchant filter, not
    /// by a hardcoded `zone == Battlefield` predicate. Pre-fix, the helper
    /// would have moved this Aura to the graveyard because the host is not
    /// on the battlefield.
    #[test]
    fn sba_shape_aura_with_graveyard_enchant_filter_survives() {
        use crate::types::ability::{FilterProp, TargetFilter, TypedFilter};
        use crate::types::keywords::Keyword;

        let mut state = setup();
        // The Aura on the battlefield with zone-aware Enchant filter.
        let aura_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Animate Dead".to_string(),
            Zone::Battlefield,
        );
        let host_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Graveyard,
        );
        {
            let host = state.objects.get_mut(&host_id).unwrap();
            host.card_types.core_types.push(CoreType::Creature);
        }
        {
            let aura = state.objects.get_mut(&aura_id).unwrap();
            aura.card_types.core_types.push(CoreType::Enchantment);
            aura.card_types.subtypes.push("Aura".to_string());
            aura.keywords.push(Keyword::Enchant(TargetFilter::Typed(
                TypedFilter::creature().properties(vec![FilterProp::InZone {
                    zone: Zone::Graveyard,
                }]),
            )));
            aura.attached_to = Some(host_id.into());
        }

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // CR 303.4c: graveyard host is legal per the Aura's enchant filter,
        // so the Aura must remain on the battlefield (NOT moved to graveyard
        // by the unattached-Aura SBA).
        assert!(
            state.battlefield.contains(&aura_id),
            "Aura with zone-aware enchant filter must survive SBA when attached to a legal graveyard host"
        );
        assert!(!state.players[0].graveyard.contains(&aura_id));
    }

    /// Issue #537 runtime pipeline test (5e) — sibling to the 5d SHAPE test.
    /// Drives the **cast pipeline** end-to-end (`handle_cast_spell` →
    /// `find_legal_targets` over the MTGJSON-parsed Enchant keyword), then
    /// runs the **SBA pipeline** (`check_state_based_actions`) against the
    /// post-attachment state. This proves the parser fix threads correctly
    /// through both pipelines.
    ///
    /// NOTE: Animate Dead's ETB-trigger reanimation (returning the graveyard
    /// creature, then re-attaching) is OUT OF SCOPE per #537's plan. The
    /// stack resolver's `validate_targets_in_chain`
    /// (`ability_utils.rs:848-856`) filters object targets to the battlefield
    /// for `Effect::Unimplemented`-placeholder Auras, which would fizzle the
    /// Aura. To exercise the SBA helper against a legal graveyard host, the
    /// attachment that a complete reanimation pipeline would create is spliced
    /// in directly; the SBA helper then runs against the same shape it would
    /// in the real pipeline. CR 117.5 / 704.3: SBAs run before priority;
    /// CR 303.4c: legality is defined by the Aura's enchant filter, not a
    /// hardcoded battlefield-only predicate.
    #[test]
    fn sba_animate_dead_pipeline_aura_survives_after_etb() {
        use crate::game::casting::handle_cast_spell;
        use crate::types::ability::TargetRef;
        use crate::types::game_state::{StackEntryKind, WaitingFor};
        use crate::types::identifiers::CardId;
        use crate::types::keywords::Keyword;
        use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
        use crate::types::phase::Phase;
        use std::str::FromStr;

        let mut state = GameState::new_two_player(42);
        state.turn_number = 2;
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        // Aura in hand, parsed through the MTGJSON FromStr path.
        let aura_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Animate Dead".to_string(),
            Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&aura_id).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.card_types.subtypes.push("Aura".to_string());
            obj.keywords
                .push(Keyword::from_str("Enchant:creature card in a graveyard").unwrap());
            obj.mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 0,
            };
        }

        // Add one black mana so the cast can be paid.
        state.players[0].mana_pool.add(ManaUnit {
            color: ManaType::Black,
            source_id: crate::types::identifiers::ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: Vec::new(),
            grants: vec![],
            expiry: None,
        });
        // Creature card in opponent's graveyard.
        let creature_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&creature_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Cast: should auto-target the only legal graveyard creature.
        let mut events = Vec::new();
        let result =
            handle_cast_spell(&mut state, PlayerId(0), aura_id, CardId(1), &mut events).unwrap();
        assert!(
            matches!(result, WaitingFor::Priority { .. }),
            "expected cast to auto-target onto stack; got {result:?}"
        );
        assert_eq!(state.stack.len(), 1);

        // Verify the cast recorded the cross-zone target on the stack.
        let entry = state.stack.front().unwrap().clone();
        let target = if let StackEntryKind::Spell {
            ability: Some(ref a),
            ..
        } = entry.kind
        {
            a.targets
                .iter()
                .find_map(|t| match t {
                    TargetRef::Object(id) => Some(*id),
                    _ => None,
                })
                .expect("Aura cast must record an Object target")
        } else {
            panic!("expected Spell entry");
        };
        assert_eq!(target, creature_id);

        // Splice in the post-ETB state (out-of-scope reanimation pipeline):
        // Aura on the battlefield, attached to the graveyard-hosted creature
        // card. This is the shape the SBA helper must accept.
        state.players[0].hand.retain(|&id| id != aura_id);
        state.stack.clear();
        {
            let obj = state.objects.get_mut(&aura_id).unwrap();
            obj.zone = Zone::Battlefield;
            obj.attached_to = Some(creature_id.into());
        }
        state.battlefield.push_back(aura_id);

        // Pipeline 2: drive SBAs. With the zone-aware Enchant filter
        // (CR 303.4c), the helper sees the graveyard host as legal and does
        // NOT yank the Aura. CR 117.5 / 704.3: SBAs run as a single event.
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.battlefield.contains(&aura_id),
            "Aura must survive SBA pass when attached to a creature card whose \
             zone matches its zone-aware Enchant filter (CR 303.4c + 117.5)"
        );
        assert!(!state.players[0].graveyard.contains(&aura_id));
    }

    #[test]
    fn sba_fixpoint_handles_cascading_deaths() {
        let mut state = setup();
        // Create a creature that will die from lethal damage
        let id = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        state.objects.get_mut(&id).unwrap().set_damage_marked(3);

        // Create an aura attached to that creature
        let aura_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Aura".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&aura_id).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Aura".to_string());
        obj.attached_to = Some(id.into());

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // Both should be in graveyard (creature dies, then aura detaches and dies)
        assert!(!state.battlefield.contains(&id));
        assert!(!state.battlefield.contains(&aura_id));
    }

    #[test]
    fn sba_poison_10_player_loses() {
        let mut state = setup();
        state.players[0].poison_counters = 10;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            }
        ));
        assert_eq!(
            player_losses_in(&events),
            [(PlayerId(0), BTreeSet::from([LossReason::Poison]))]
        );
    }

    #[test]
    fn sba_poison_9_player_survives() {
        let mut state = setup();
        state.players[0].poison_counters = 9;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(!matches!(state.waiting_for, WaitingFor::GameOver { .. }));
    }

    #[test]
    fn archenemy_uses_individual_poison_threshold() {
        let mut state = GameState::new(FormatConfig::archenemy(), 4, 42);
        state.players[0].poison_counters = 10;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            }
        ));
    }

    #[test]
    fn archenemy_hero_poison_loss_does_not_eliminate_team() {
        let mut state = GameState::new(FormatConfig::archenemy(), 4, 42);
        state.players[1].poison_counters = 10;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[1].is_eliminated);
        assert!(!state.players[2].is_eliminated);
        assert!(!state.players[3].is_eliminated);
        assert!(!matches!(state.waiting_for, WaitingFor::GameOver { .. }));
    }

    #[test]
    fn sba_no_actions_when_nothing_to_do() {
        let mut state = setup();
        create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        // No zone change events should have been generated
        assert!(events.is_empty());
    }

    #[test]
    fn sba_aura_detaches_when_host_gains_protection() {
        // CR 702.16c: a creature enchanted by an opponent's white
        // Aura (Pacifism) that gains protection from white (Mother of Runes) →
        // the Aura is put into its owner's graveyard as a state-based action.
        // CR 704.5m: An illegal Aura is put into its owner's graveyard.
        let mut state = setup();
        let creature = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        let aura = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Pacifism".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&aura).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Enchantment);
            obj.card_types.subtypes.push("Aura".to_string());
            obj.color.push(crate::types::mana::ManaColor::White);
            obj.attached_to = Some(creature.into());
        }
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .attachments
            .push(aura);
        // Host gains protection from white.
        state.objects.get_mut(&creature).unwrap().keywords.push(
            crate::types::keywords::Keyword::Protection(
                crate::types::keywords::ProtectionTarget::Color(
                    crate::types::mana::ManaColor::White,
                ),
            ),
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // CR 704.5m: the now-illegal Aura goes to its owner's graveyard.
        assert!(
            !state.battlefield.contains(&aura),
            "an Aura on a host that gained protection must detach"
        );
        assert!(
            state.players[1].graveyard.contains(&aura),
            "the illegal Aura must move to its owner's graveyard"
        );
    }

    #[test]
    fn sba_player_aura_detaches_when_player_gains_protection() {
        // CR 702.16c: a player with protection from everything can't be
        // enchanted by an Aura.
        // CR 704.5m: An Aura attached to an illegal player is put into its
        // owner's graveyard.
        let mut state = setup();
        let aura = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Curse".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&aura).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Enchantment);
            obj.card_types.subtypes.push("Aura".to_string());
            obj.attached_to = Some(crate::game::game_object::AttachTarget::Player(PlayerId(0)));
        }
        state.add_transient_continuous_effect(
            aura,
            PlayerId(0),
            crate::types::ability::Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: PlayerId(0) },
            vec![crate::types::ability::ContinuousModification::AddKeyword {
                keyword: crate::types::keywords::Keyword::Protection(
                    crate::types::keywords::ProtectionTarget::Everything,
                ),
            }],
            None,
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(!state.battlefield.contains(&aura));
        assert!(state.players[1].graveyard.contains(&aura));
    }

    #[test]
    fn sba_equipment_unattaches_when_host_gains_protection_from_artifacts() {
        // CR 702.16d: an equipped creature that gains protection from artifacts
        // can't be equipped by artifact Equipment.
        // CR 704.5n: Illegal Equipment unattaches but stays on the battlefield.
        let mut state = setup();
        let creature = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        let equip = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Sword".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&equip).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Artifact);
            obj.card_types.subtypes.push("Equipment".to_string());
            obj.attached_to = Some(creature.into());
        }
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .attachments
            .push(equip);
        state.objects.get_mut(&creature).unwrap().keywords.push(
            crate::types::keywords::Keyword::Protection(
                // `source_matches_card_type` matches the lowercase type word
                // (the form the parser stores for "protection from artifacts").
                crate::types::keywords::ProtectionTarget::CardType("artifact".to_string()),
            ),
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // CR 704.5n: Equipment stays on the battlefield, but unattached.
        assert!(
            state.battlefield.contains(&equip),
            "Equipment stays on the battlefield (CR 704.5n)"
        );
        assert_eq!(
            state.objects.get(&equip).unwrap().attached_to,
            None,
            "Equipment must unattach from a host that gained protection from artifacts"
        );
    }

    #[test]
    fn sba_legal_aura_stays_attached() {
        // Regression guard: an Aura on a legal host (no protection / prohibition)
        // is not detached by the SBA re-check.
        let mut state = setup();
        let creature = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        let aura = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Aura".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&aura).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Enchantment);
            obj.card_types.subtypes.push("Aura".to_string());
            obj.attached_to = Some(creature.into());
        }
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .attachments
            .push(aura);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.battlefield.contains(&aura),
            "a legal Aura must remain attached"
        );
        assert_eq!(
            state.objects.get(&aura).unwrap().attached_to,
            Some(creature.into())
        );
    }

    #[test]
    fn sba_equipment_on_battlefield_without_attachment_stays() {
        let mut state = setup();
        // Equipment on battlefield with no attached_to is a valid state
        let equip_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Sword".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&equip_id).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Artifact);
        obj.card_types.subtypes.push("Equipment".to_string());

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // Equipment should stay on battlefield, no events generated
        assert!(state.battlefield.contains(&equip_id));
        assert!(events.is_empty());
    }

    // ---------------------------------------------------------------------
    // Issue #1368 regression suite: CR 704.5n names Equipment and
    // Fortification identically ("If an Equipment or Fortification is
    // attached to an illegal permanent or to a player, it becomes
    // unattached..."). `check_unattached_equipment` previously matched only
    // the "Equipment" subtype, so a Fortification attached to an illegal
    // permanent that has not left the zone it was in (a land that gained
    // protection from artifacts, a nonland permanent) or to a player kept a
    // stale `attached_to` forever — this sweep never ran for that subtype. A
    // host that LEAVES — a permanent leaving the zone it was in — is a
    // different authority: the departure itself ends the edge (CR 701.3d),
    // not this pass. These tests mirror the existing Equipment SBA tests
    // above so the two attachment kinds are held to the same bar; the
    // Equipment cases are re-asserted here too as a regression guard that
    // broadening the filter to `||` did not change Equipment's own behavior.
    // ---------------------------------------------------------------------

    #[test]
    fn sba_fortification_unattaches_when_host_gains_protection_from_artifacts() {
        // Direct Fortification analog of
        // `sba_equipment_unattaches_when_host_gains_protection_from_artifacts`
        // — CR 702.16d covers Equipment and Fortifications identically.
        let mut state = setup();
        let land = create_land(&mut state, CardId(1), PlayerId(0), "Forest");
        let fort = create_fortification(&mut state, CardId(2), PlayerId(0), "Darksteel Garrison");
        state.objects.get_mut(&fort).unwrap().attached_to = Some(land.into());
        state.objects.get_mut(&land).unwrap().attachments.push(fort);
        state.objects.get_mut(&land).unwrap().keywords.push(
            crate::types::keywords::Keyword::Protection(
                crate::types::keywords::ProtectionTarget::CardType("artifact".to_string()),
            ),
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.battlefield.contains(&fort),
            "Fortification stays on the battlefield (CR 704.5n)"
        );
        assert_eq!(
            state.objects.get(&fort).unwrap().attached_to,
            None,
            "Fortification must unattach from a host that gained protection from artifacts"
        );
    }

    #[test]
    fn sba_fortification_attached_to_player_always_unattaches() {
        // CR 704.5n: "...or to a player at all" — Fortification can never
        // legally attach to a player, mirroring the Equipment/player case
        // covered by `sba_player_aura_detaches_when_player_gains_protection`'s
        // Aura sibling. No real Fortify ability can target a player, but the
        // SBA must defensively cover the case (e.g. a buggy effect, or a
        // future "attach to any permanent or player" effect) exactly as it
        // already does for Equipment.
        let mut state = setup();
        let fort = create_fortification(&mut state, CardId(1), PlayerId(1), "Darksteel Garrison");
        state.objects.get_mut(&fort).unwrap().attached_to =
            Some(crate::game::game_object::AttachTarget::Player(PlayerId(0)));

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.battlefield.contains(&fort),
            "Fortification stays on the battlefield (CR 704.5n)"
        );
        assert_eq!(state.objects.get(&fort).unwrap().attached_to, None);
    }

    #[test]
    fn sba_legal_fortification_stays_attached() {
        // Regression guard: a Fortification on a legal land host (on the
        // battlefield, no protection/prohibition) is not detached by the SBA
        // re-check — direct analog of `sba_legal_aura_stays_attached`.
        let mut state = setup();
        let land = create_land(&mut state, CardId(1), PlayerId(0), "Forest");
        let fort = create_fortification(&mut state, CardId(2), PlayerId(0), "Darksteel Garrison");
        state.objects.get_mut(&fort).unwrap().attached_to = Some(land.into());
        state.objects.get_mut(&land).unwrap().attachments.push(fort);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.battlefield.contains(&fort),
            "a legal Fortification must remain attached"
        );
        assert_eq!(
            state.objects.get(&fort).unwrap().attached_to,
            Some(land.into())
        );
    }

    #[test]
    fn sba_fortification_unattaches_when_attached_to_a_nonland_permanent() {
        // CR 704.5n + CR 301.6: "A Fortification ... can't legally be
        // attached to an object that isn't a land" — this must hold
        // continuously, not just at the moment Fortify chose its target.
        // Here the Fortification is wired directly onto a creature host
        // (bypassing Fortify activation entirely) to prove the SBA itself
        // repairs the illegal state regardless of how it was produced —
        // `is_valid_attachment_target`'s non-Enchant branch must check the
        // host's permanent type, not just its zone.
        let mut state = setup();
        let creature = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        let fort = create_fortification(&mut state, CardId(2), PlayerId(0), "Darksteel Garrison");
        state.objects.get_mut(&fort).unwrap().attached_to = Some(creature.into());
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .attachments
            .push(fort);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.battlefield.contains(&fort),
            "Fortification stays on the battlefield (CR 704.5n)"
        );
        assert_eq!(
            state.objects.get(&fort).unwrap().attached_to,
            None,
            "a Fortification attached to a non-land permanent must unattach (CR 301.6)"
        );
    }

    #[test]
    fn sba_equipment_unattaches_when_attached_to_a_noncreature_permanent() {
        // Symmetric Equipment case for the same CR 301.5 host-type axis:
        // "An Equipment ... can't legally be attached to anything that isn't
        // a creature." Wired directly onto a land host (bypassing Equip
        // activation) to isolate the SBA re-check.
        let mut state = setup();
        let land = create_land(&mut state, CardId(1), PlayerId(0), "Forest");
        let equip = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Sword".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&equip).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.card_types.subtypes.push("Equipment".to_string());
            obj.attached_to = Some(land.into());
        }
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .attachments
            .push(equip);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.battlefield.contains(&equip),
            "Equipment stays on the battlefield (CR 704.5n)"
        );
        assert_eq!(
            state.objects.get(&equip).unwrap().attached_to,
            None,
            "Equipment attached to a non-creature permanent must unattach (CR 301.5c)"
        );
    }

    /// Build a permanent carrying BOTH the "Equipment" and "Fortification"
    /// subtypes (no current Oracle precedent, but rule-text-legal) for the
    /// dual-subtype host-type-conjunction tests below.
    fn create_equipment_and_fortification(
        state: &mut GameState,
        card_id: CardId,
        owner: PlayerId,
        name: &str,
    ) -> crate::types::identifiers::ObjectId {
        let id = create_object(state, card_id, owner, name.to_string(), Zone::Battlefield);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.card_types.subtypes.push("Equipment".to_string());
        obj.card_types.subtypes.push("Fortification".to_string());
        id
    }

    #[test]
    fn sba_dual_subtype_attachment_unattaches_from_creature_missing_land_type() {
        // CR 301.5 + CR 301.6 apply simultaneously to a card with both the
        // "Equipment" and "Fortification" subtypes: its host must be BOTH a
        // creature AND a land. A plain creature host (no land type) satisfies
        // only the Equipment half of the requirement, so the SBA must still
        // unattach it — the conjunction, not just one of the two checks,
        // must hold. (Regression for the dual-subtype gap where an if/else
        // priority order would have checked only the Equipment requirement
        // and ignored Fortification's.)
        let mut state = setup();
        let creature = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        let dual = create_equipment_and_fortification(&mut state, CardId(2), PlayerId(0), "Dual");
        state.objects.get_mut(&dual).unwrap().attached_to = Some(creature.into());
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .attachments
            .push(dual);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.battlefield.contains(&dual),
            "stays on the battlefield (CR 704.5n)"
        );
        assert_eq!(
            state.objects.get(&dual).unwrap().attached_to,
            None,
            "a creature-only host satisfies Equipment's requirement but not \
             Fortification's, so the dual-subtype attachment must unattach"
        );
    }

    #[test]
    fn sba_dual_subtype_attachment_stays_attached_to_a_land_creature() {
        // Positive control: a host that is BOTH a creature and a land (an
        // animated land-creature) satisfies the full conjunction, so the
        // dual-subtype attachment legally stays attached.
        let mut state = setup();
        let land_creature = create_land(&mut state, CardId(1), PlayerId(0), "Animated Forest");
        state
            .objects
            .get_mut(&land_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let dual = create_equipment_and_fortification(&mut state, CardId(2), PlayerId(0), "Dual");
        state.objects.get_mut(&dual).unwrap().attached_to = Some(land_creature.into());
        state
            .objects
            .get_mut(&land_creature)
            .unwrap()
            .attachments
            .push(dual);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.battlefield.contains(&dual));
        assert_eq!(
            state.objects.get(&dual).unwrap().attached_to,
            Some(land_creature.into()),
            "a host that is both a creature and a land satisfies the full \
             Equipment + Fortification conjunction"
        );
    }

    #[test]
    fn sba_fortification_on_battlefield_without_attachment_stays() {
        // Direct Fortification analog of
        // `sba_equipment_on_battlefield_without_attachment_stays`.
        let mut state = setup();
        let fort = create_fortification(&mut state, CardId(1), PlayerId(0), "Darksteel Garrison");

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.battlefield.contains(&fort));
        assert!(events.is_empty());
    }

    #[test]
    fn sba_equipment_and_fortification_unattach_independently_in_same_pass() {
        // CR 704.5n: one sweep pass must unattach BOTH an illegal Equipment
        // and an illegal Fortification, each judged by its own
        // `is_valid_attachment_target` re-check without interfering with the
        // other. Coupling the two subtypes' legality — validating an Equipment
        // against a land host, or a Fortification against a creature host —
        // would leave one of them attached.
        //
        // Every host stays in the zone it was in for the whole pass, so the
        // illegality is in place (CR 301.5, CR 301.6) and the sweep is the
        // only authority that can end these edges. Each host also carries a
        // LEGAL attachment of the other kind, so the same pass that catches an
        // under-collecting sweep also catches an over-collecting one. The
        // attachments are wired directly, bypassing Equip/Fortify activation,
        // which CR 701.3b would refuse for an illegal host.
        let mut state = setup();
        let creature = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        let land = create_land(&mut state, CardId(2), PlayerId(0), "Forest");

        // CR 301.5: an Equipment can't legally be attached to a non-creature.
        let equip_on_land = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Sword".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&equip_on_land).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.card_types.subtypes.push("Equipment".to_string());
            obj.attached_to = Some(land.into());
        }
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .attachments
            .push(equip_on_land);

        // CR 301.6: a Fortification can't legally be attached to a non-land.
        let fort_on_creature =
            create_fortification(&mut state, CardId(4), PlayerId(0), "Darksteel Garrison");
        state
            .objects
            .get_mut(&fort_on_creature)
            .unwrap()
            .attached_to = Some(creature.into());
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .attachments
            .push(fort_on_creature);

        // The legal pair of the same two kinds, on the same two hosts.
        let equip_on_creature = create_object(
            &mut state,
            CardId(5),
            PlayerId(0),
            "Bonesplitter".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&equip_on_creature).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.card_types.subtypes.push("Equipment".to_string());
            obj.attached_to = Some(creature.into());
        }
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .attachments
            .push(equip_on_creature);

        let fort_on_land = create_fortification(&mut state, CardId(6), PlayerId(0), "C.A.M.P.");
        state.objects.get_mut(&fort_on_land).unwrap().attached_to = Some(land.into());
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .attachments
            .push(fort_on_land);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.battlefield.contains(&equip_on_land),
            "CR 704.5n: the unattached Equipment remains on the battlefield"
        );
        assert!(
            state.battlefield.contains(&fort_on_creature),
            "CR 704.5n: the unattached Fortification remains on the battlefield"
        );
        assert_eq!(
            state.objects[&equip_on_land].attached_to, None,
            "CR 301.5c: an Equipment attached to a land must unattach"
        );
        assert_eq!(
            state.objects[&fort_on_creature].attached_to, None,
            "CR 301.6: a Fortification attached to a creature must unattach"
        );

        // The legal attachment of the other kind on each host survives the same
        // pass, which is what makes the two judgements independent rather than
        // one sweep clearing whatever it finds.
        assert_eq!(
            state.objects[&equip_on_creature].attached_to,
            Some(creature.into()),
            "a legally equipped creature keeps its Equipment through the same pass"
        );
        assert_eq!(
            state.objects[&fort_on_land].attached_to,
            Some(land.into()),
            "a legally fortified land keeps its Fortification through the same pass"
        );
        assert_eq!(
            state.objects[&creature].attachments,
            vec![equip_on_creature],
            "the creature host keeps only the legal Equipment"
        );
        assert_eq!(
            state.objects[&land].attachments,
            vec![fort_on_land],
            "the land host keeps only the legal Fortification"
        );
    }

    #[test]
    fn sba_phased_out_fortification_with_illegal_host_is_skipped() {
        // CR 702.26b: a phased-out Fortification is treated as though it
        // doesn't exist, so the SBA must not touch it even though its host is
        // an illegal one — direct analog of the phased-out Equipment guard
        // implied by `battlefield_phased_in_ids` filtering.
        //
        // The illegal host here is a creature that is NOT a land: CR 301.6
        // requires a Fortification's host to be a land, so this fails
        // `is_valid_attachment_target` while both permanents stay put. Host
        // EXIT is deliberately not the vehicle — `zones::move_to_zone` now
        // severs the attachment graph itself per CR 701.3d, so a departing
        // host would clear the pointer before this SBA ever ran and the
        // assertion would no longer be about the SBA at all.
        let mut state = setup();
        let host = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        let fort = create_fortification(&mut state, CardId(2), PlayerId(0), "Darksteel Garrison");
        {
            let obj = state.objects.get_mut(&fort).unwrap();
            obj.attached_to = Some(host.into());
            obj.phase_status = crate::game::game_object::PhaseStatus::PhasedOut {
                cause: crate::game::game_object::PhaseOutCause::Directly,
            };
        }
        state.objects.get_mut(&host).unwrap().attachments.push(fort);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert_eq!(
            state.objects.get(&fort).unwrap().attached_to,
            Some(host.into()),
            "a phased-out Fortification is skipped by the SBA re-check"
        );
    }

    #[test]
    fn sba_phased_in_fortification_with_illegal_host_is_unattached() {
        // Reach guard for the test above: the ONLY thing keeping that
        // Fortification attached is its phased-out status. With the identical
        // illegal host and the attachment phased in, CR 704.5n unattaches it —
        // proving the SBA genuinely reaches this shape and the phased-out
        // assertion is not passing for some unrelated reason.
        let mut state = setup();
        let host = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        let fort = create_fortification(&mut state, CardId(2), PlayerId(0), "Darksteel Garrison");
        state.objects.get_mut(&fort).unwrap().attached_to = Some(host.into());
        state.objects.get_mut(&host).unwrap().attachments.push(fort);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert_eq!(
            state.objects.get(&fort).unwrap().attached_to,
            None,
            "CR 704.5n: a phased-in Fortification on a non-land host unattaches"
        );
        assert!(
            state.battlefield.contains(&fort),
            "CR 704.5n: it remains on the battlefield"
        );
    }

    // ----------------- end Issue #1368 regression suite ------------------

    #[test]
    fn sba_aura_still_goes_to_graveyard_when_target_leaves() {
        let mut state = setup();
        // Create a creature that will die
        let creature_id = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        state
            .objects
            .get_mut(&creature_id)
            .unwrap()
            .set_damage_marked(3);

        // Create an aura attached to the creature
        let aura_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Pacifism".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&aura_id).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Aura".to_string());
        obj.attached_to = Some(creature_id.into());

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // Both should be gone from battlefield
        assert!(!state.battlefield.contains(&creature_id));
        assert!(!state.battlefield.contains(&aura_id));
        // Aura goes to graveyard (not stays on battlefield like equipment)
        assert!(state.players[0].graveyard.contains(&aura_id));
    }

    fn create_planeswalker(
        state: &mut GameState,
        card_id: CardId,
        owner: PlayerId,
        name: &str,
        loyalty: u32,
    ) -> ObjectId {
        let id = create_object(state, card_id, owner, name.to_string(), Zone::Battlefield);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Planeswalker);
        // CR 306.5b: loyalty field and counter map mirror each other.
        obj.set_loyalty(Some(loyalty));
        obj.counters_mut(Reader::Outside)
            .insert(crate::types::counter::CounterType::Loyalty, loyalty);
        obj.entered_battlefield_turn = Some(state.turn_number);
        id
    }

    #[test]
    fn sba_zero_loyalty_planeswalker_dies() {
        let mut state = setup();
        let pw = create_planeswalker(&mut state, CardId(1), PlayerId(0), "Jace", 0);
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(!state.battlefield.contains(&pw));
        assert!(state.players[0].graveyard.contains(&pw));
    }

    #[test]
    fn sba_positive_loyalty_planeswalker_survives() {
        let mut state = setup();
        let pw = create_planeswalker(&mut state, CardId(1), PlayerId(0), "Jace", 3);
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(state.battlefield.contains(&pw));
    }

    // --- N-player SBA tests ---

    #[test]
    fn sba_three_player_one_dies_game_continues() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
        state.players[1].life = 0;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        // P1 eliminated but game continues
        assert!(state.players[1].is_eliminated);
        assert!(!matches!(state.waiting_for, WaitingFor::GameOver { .. }));
    }

    #[test]
    fn sba_object_destroying_suppressed_while_replacement_choice_pending() {
        // CR 704.4 + CR 616.1: the SBA loop runs directly while an event is paused
        // mid-entry on a replacement-order choice. The concurrent player-loss SBA
        // must still fire, but the object-destroying zero-toughness SBA must NOT
        // run against a permanent still entering as a 0/0 (its counters have not
        // landed). Three players so eliminating one does not end the game.
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);

        // A permanent mid-entry as a 0/0 (ETB counters not yet placed), P0's.
        let entering = create_creature(&mut state, CardId(9130), PlayerId(0), "Entering 0/0", 0, 0);

        // A replacement choice is pending: resolution is paused mid-event. The
        // proposed event's contents are irrelevant here — only `is_some()` matters.
        state.pending_replacement = Some(crate::types::game_state::PendingReplacement {
            damage_batch_id: Default::default(),
            damage_delivery_owner: None,
            settled_damage_guards: Default::default(),
            proposed: ProposedEvent::Draw {
                player_id: PlayerId(0),
                count: 1,
                stage: DrawEventStage::Individual,
                applied: HashSet::new(),
            },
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
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            excess_recipient: None,
            lifelink_bonus: 0,
            source_incarnation: None,
            may_cost_paid: false,
            may_cost_remaining: None,
            delivery_boundary: None,
            unrepresentable_life_change: Default::default(),
        });

        // A concurrent player-loss SBA (P2 at 0 life) — the reason reconcile runs
        // the SBA loop mid-choice in the first place.
        state.players[2].life = 0;

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // Player-loss SBA still processed (guard sits AFTER the player-loss block)...
        assert!(
            state.players[2].is_eliminated,
            "player-loss SBA must still run while a replacement choice is pending"
        );
        // ...but the still-entering 0/0 is spared (CR 704.4): zero-toughness skipped.
        assert_eq!(
            state.objects[&entering].zone,
            Zone::Battlefield,
            "a 0-toughness creature must NOT be destroyed while a replacement choice \
             is pending mid-resolution (CR 704.4); got {:?}",
            state.objects[&entering].zone,
        );

        // Sanity: once the choice is answered (no pending replacement), the SAME
        // 0-toughness creature IS destroyed — proving the guard, not some unrelated
        // exemption, is what spared it above.
        state.pending_replacement = None;
        check_state_based_actions(&mut state, &mut events);
        assert_eq!(
            state.objects[&entering].zone,
            Zone::Graveyard,
            "with no pending replacement the zero-toughness SBA (CR 704.5f) must \
             destroy the 0/0"
        );
    }

    #[test]
    fn sba_pauses_after_zero_toughness_replacement_choice_before_lethal_damage() {
        let mut state = setup();
        let zero = create_creature(&mut state, CardId(9131), PlayerId(0), "Finality 0/0", 0, 0);
        state
            .objects
            .get_mut(&zero)
            .expect("zero-toughness creature exists")
            .counters_mut(Reader::Outside)
            .insert(CounterType::Finality, 1);
        let lethal = create_creature(
            &mut state,
            CardId(9132),
            PlayerId(0),
            "Independent lethal",
            2,
            2,
        );
        state
            .objects
            .get_mut(&lethal)
            .expect("lethal creature exists")
            .set_damage_marked(2);

        let redirect_source = create_object(
            &mut state,
            CardId(9133),
            PlayerId(0),
            "Competing graveyard redirect".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&redirect_source)
            .expect("redirect source exists")
            .replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::Moved)
            .destination_zone(Zone::Graveyard)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: Zone::Library,
                    target: TargetFilter::SelfRef,
                    owner_library: true,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: Vec::new(),
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
            ))]
        .into();

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        let WaitingFor::ReplacementChoice { candidates, .. } = state.waiting_for.clone() else {
            panic!(
                "zero-toughness finality plus a competing redirect must park a CR 616 choice, got {:?}",
                state.waiting_for
            );
        };
        let finality_index = candidates
            .iter()
            .position(|candidate| candidate.source_id == zero)
            .expect("the finality replacement must retain the dying permanent identity");
        assert_eq!(candidates[finality_index].description, "Exile it instead");
        assert_eq!(state.objects[&zero].zone, Zone::Battlefield);
        assert_eq!(
            state.objects[&lethal].zone,
            Zone::Battlefield,
            "lethal SBA must not run after zero-toughness parks a replacement choice"
        );

        state.priority_player = PlayerId(0);
        crate::game::engine::apply_as_current(
            &mut state,
            GameAction::ChooseReplacement {
                index: finality_index,
            },
        )
        .expect("choose the finality redirect");
        check_state_based_actions(&mut state, &mut events);

        assert_eq!(state.objects[&zero].zone, Zone::Exile);
        assert_eq!(
            state.objects[&lethal].zone,
            Zone::Library,
            "after the choice settles, the independent lethal SBA must resolve through the \
             remaining graveyard redirect"
        );
    }

    #[test]
    fn sba_object_destroying_unfrozen_after_parked_chooser_eliminated() {
        // CR 800.4a + CR 704.4: complements the sibling suppression test — here the
        // eliminated player IS the parked chooser, so do_eliminate clears
        // pending_replacement, the sba.rs guard no longer bails, and the
        // object-destroying SBAs resume WITHIN the same check. 3 players so the game
        // continues after one elimination.
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);

        // P0's 0/0 — spared by the guard while a replacement is pending.
        let entering = create_creature(&mut state, CardId(9130), PlayerId(0), "Entering 0/0", 0, 0);

        // Chooser C = P2 is ALSO the loser (0 life). Latched key = ReplacementChoice{P2}.
        state.players[2].life = 0;
        state.waiting_for = WaitingFor::ReplacementChoice {
            player: PlayerId(2),
            candidate_count: 1,
            candidates: vec![],
            kind: Default::default(),
            last_applied_decides: false,
            remember_identity: None,
        };
        state.pending_replacement = Some(crate::types::game_state::PendingReplacement {
            damage_batch_id: Default::default(),
            damage_delivery_owner: None,
            settled_damage_guards: Default::default(),
            proposed: ProposedEvent::Draw {
                player_id: PlayerId(2),
                count: 1,
                stage: DrawEventStage::Individual,
                applied: HashSet::new(),
            },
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
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            excess_recipient: None,
            lifelink_bonus: 0,
            source_incarnation: None,
            may_cost_paid: false,
            may_cost_remaining: None,
            delivery_boundary: None,
            unrepresentable_life_change: Default::default(),
        });

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[2].is_eliminated);
        assert!(
            state.pending_replacement.is_none(),
            "the eliminated chooser's parked replacement must be cleared"
        );
        // Revert-failing vs no-clear: with the choice cleared, the guard no longer
        // bails and CR 704.5f destroys the 0/0.
        assert_eq!(
            state.objects[&entering].zone,
            Zone::Graveyard,
            "once the parked chooser leaves, object-destroying SBAs resume and the 0/0 dies"
        );
        assert!(
            !matches!(state.waiting_for, WaitingFor::GameOver { .. }),
            "two survivors remain — the game must continue"
        );
    }

    #[test]
    fn sba_three_player_two_die_simultaneously_ends_game() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
        state.players[1].life = 0;
        state.players[2].life = -3;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        // Both eliminated, P0 wins
        assert!(state.players[1].is_eliminated);
        assert!(state.players[2].is_eliminated);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));
    }

    #[test]
    fn sba_eliminated_player_not_re_checked() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
        // P1 already eliminated with 0 life
        state.players[1].is_eliminated = true;
        state.eliminated_players.push(PlayerId(1));
        state.players[1].life = 0;
        state.players[2].life = 0;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        // No new events for already-eliminated player; P2's loss is the reach guard.
        assert_eq!(
            player_losses_in(&events),
            [(PlayerId(2), BTreeSet::from([LossReason::LifeTotal]))]
        );
    }

    #[test]
    fn sba_commander_damage_21_eliminates_player() {
        use crate::types::game_state::CommanderDamageEntry;

        let mut state = GameState::new(FormatConfig::commander(), 4, 42);
        let cmd_id = ObjectId(999);
        // Player 1 has taken 21 commander damage from cmd_id
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander: cmd_id,
            damage: 21,
        });
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        // P1 should be eliminated
        assert!(state.players[1].is_eliminated);
        assert!(state.eliminated_players.contains(&PlayerId(1)));
        // Game should NOT be over (3 remaining players)
        assert!(!matches!(state.waiting_for, WaitingFor::GameOver { .. }));
    }

    #[test]
    fn sba_commander_damage_20_does_not_eliminate() {
        use crate::types::game_state::CommanderDamageEntry;

        let mut state = GameState::new(FormatConfig::commander(), 4, 42);
        let cmd_id = ObjectId(999);
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander: cmd_id,
            damage: 20,
        });
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        // P1 should NOT be eliminated (threshold is 21)
        assert!(!state.players[1].is_eliminated);
    }

    #[test]
    fn sba_commander_damage_skipped_in_non_commander_format() {
        use crate::types::game_state::CommanderDamageEntry;

        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
        let cmd_id = ObjectId(999);
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander: cmd_id,
            damage: 100,
        });
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        // Not a commander format -> threshold is None -> no elimination
        assert!(!state.players[1].is_eliminated);
    }

    #[test]
    fn sba_2hg_team_dies_together() {
        // CR 810.4 + CR 810.8c + CR 810.9a: a team's life total is shared, so
        // the loss check is against the TEAM's combined total, not either
        // member's individual `life` field. Team A's combined total here is
        // -10 + 5 = -5 <= 0, so the team loses even though player 1 (the
        // teammate) individually still has positive life.
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.players[0].life = -10;
        state.players[1].life = 5;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        // Both team A members eliminated
        assert!(state.players[0].is_eliminated);
        assert!(state.players[1].is_eliminated);
        assert_eq!(
            player_losses_in(&events),
            [
                (PlayerId(0), BTreeSet::from([LossReason::LifeTotal])),
                (PlayerId(1), BTreeSet::from([LossReason::LifeTotal])),
            ]
        );
        // Team B wins
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver { winner: Some(_) }
        ));
    }

    #[test]
    fn sba_2hg_commander_team_dies_together_at_zero_shared_life() {
        // CR 810.8c: the 60-life shared total at 0 or less loses the team
        // the game, even though each head individually still has life.
        let mut state = GameState::new(FormatConfig::two_headed_giant_commander(), 4, 42);
        state.players[0].life = -10;
        state.players[1].life = 10;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[0].is_eliminated);
        assert!(state.players[1].is_eliminated);
        assert!(!state.players[2].is_eliminated);
        assert!(!state.players[3].is_eliminated);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver { winner: Some(_) }
        ));
    }

    #[test]
    fn sba_2hg_commander_team_loses_at_fifteen_shared_poison() {
        // CR 810.8d: 15+ poison shared by the team loses the game. Ten on
        // one head alone is not enough — the 2HG threshold, not CR 704.5c's.
        let mut state = GameState::new(FormatConfig::two_headed_giant_commander(), 4, 42);
        state.players[0].poison_counters = 10;
        state.players[1].poison_counters = 5;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[0].is_eliminated);
        assert!(state.players[1].is_eliminated);
        assert_eq!(
            player_losses_in(&events),
            [
                (PlayerId(0), BTreeSet::from([LossReason::Poison])),
                (PlayerId(1), BTreeSet::from([LossReason::Poison])),
            ]
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver { winner: Some(_) }
        ));
    }

    /// CR 704.5a: the pending-loss check reads the collectors, so the Horde seat, which has no
    /// life total, is no pending loser at 0 life.
    #[test]
    fn pending_player_loss_reads_the_collectors() {
        let mut state = GameState::new(
            FormatConfig::horde(
                crate::types::format::ChallengeDeck::CybermanHorde.default_ruleset(),
            ),
            3,
            42,
        );
        assert!(crate::game::horde::player_has_no_life_total(
            &state,
            PlayerId(0)
        ));
        state.players[0].life = 0;
        assert!(player_losses(&state).is_empty());
        assert!(!has_pending_player_loss_sba(&state, None));

        state.players[0].life = 20;
        state.players[1].life = 0;
        state.players[2].life = 0;
        assert_eq!(
            player_losses(&state),
            BTreeMap::from([
                (PlayerId(1), BTreeSet::from([LossReason::LifeTotal])),
                (PlayerId(2), BTreeSet::from([LossReason::LifeTotal])),
            ])
        );
        assert!(has_pending_player_loss_sba(&state, None));
    }

    #[test]
    fn sba_2hg_commander_fourteen_shared_poison_does_not_eliminate() {
        let mut state = GameState::new(FormatConfig::two_headed_giant_commander(), 4, 42);
        state.players[0].poison_counters = 10;
        state.players[1].poison_counters = 4;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(!state.players[0].is_eliminated);
        assert!(!state.players[1].is_eliminated);
        assert!(!matches!(state.waiting_for, WaitingFor::GameOver { .. }));
    }

    #[test]
    fn sba_2hg_commander_damage_21_to_one_head_eliminates_the_team() {
        use crate::types::game_state::CommanderDamageEntry;

        // CR 903.10a + CR 810.8a: the dealt head loses at 21 from one
        // commander, and the team loses with it.
        let mut state = GameState::new(FormatConfig::two_headed_giant_commander(), 4, 42);
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander: ObjectId(999),
            damage: 21,
        });
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[0].is_eliminated);
        assert!(state.players[1].is_eliminated);
        assert!(!state.players[2].is_eliminated);
        // CR 704.6c for P1; CR 810.8a folds its teammate P0 in.
        assert_eq!(
            player_losses_in(&events),
            [
                (PlayerId(1), BTreeSet::from([LossReason::CommanderDamage])),
                (PlayerId(0), BTreeSet::from([LossReason::CommanderDamage])),
            ]
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver { winner: Some(_) }
        ));
    }

    #[test]
    fn sba_2hg_commander_damage_tracks_per_head_not_pooled_per_team() {
        use crate::types::game_state::CommanderDamageEntry;

        // CR-compositional reading (no CR rule defines the combination):
        // 10 on one head plus 11 on the other from the same commander is
        // not lethal — CR 903.10a counts per player. Some groups pool
        // per-team instead; this pins the engine's reading.
        let mut state = GameState::new(FormatConfig::two_headed_giant_commander(), 4, 42);
        let cmd_id = ObjectId(999);
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(0),
            commander: cmd_id,
            damage: 10,
        });
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander: cmd_id,
            damage: 11,
        });
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(!state.players[0].is_eliminated);
        assert!(!state.players[1].is_eliminated);
        assert!(!matches!(state.waiting_for, WaitingFor::GameOver { .. }));
    }

    #[test]
    fn sba_archenemy_commander_heroes_lose_together_at_zero_shared_life() {
        use crate::types::format::FormatConfig;

        // CR 810.8c-via-904.13b: the heroes' shared 60 at 0 or less loses
        // every hero the game, and the archenemy wins.
        let mut state = GameState::new(FormatConfig::archenemy_commander(), 4, 42);
        state.players[1].life = -10;
        state.players[2].life = 10;
        state.players[3].life = 0;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(!state.players[0].is_eliminated);
        assert!(state.players[1].is_eliminated);
        assert!(state.players[2].is_eliminated);
        assert!(state.players[3].is_eliminated);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));
    }

    #[test]
    fn sba_archenemy_commander_archenemy_loss_lets_heroes_win() {
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::archenemy_commander(), 4, 42);
        state.players[0].life = 0;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[0].is_eliminated);
        assert!(!state.players[1].is_eliminated);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            }
        ));
    }

    #[test]
    fn sba_archenemy_commander_ten_poison_eliminates_one_hero_and_team() {
        use crate::types::format::FormatConfig;

        // CR 904.13c + CR 810.8a-via-904.13b: one hero at 10 poison loses,
        // and the team loses with them.
        let mut state = GameState::new(FormatConfig::archenemy_commander(), 4, 42);
        state.players[2].poison_counters = 10;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(!state.players[0].is_eliminated);
        assert!(state.players[1].is_eliminated);
        assert!(state.players[2].is_eliminated);
        assert!(state.players[3].is_eliminated);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));
    }

    #[test]
    fn sba_archenemy_commander_split_poison_is_not_lethal() {
        use crate::types::format::FormatConfig;

        // CR 904.13c pins the life/poison split: 9 + 9 across two heroes
        // would kill a 2HG team (15 shared) but nobody here — poison is
        // individual even though life is shared.
        let mut state = GameState::new(FormatConfig::archenemy_commander(), 4, 42);
        state.players[1].poison_counters = 9;
        state.players[2].poison_counters = 9;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(!state.players[0].is_eliminated);
        assert!(!state.players[1].is_eliminated);
        assert!(!state.players[2].is_eliminated);
        assert!(!state.players[3].is_eliminated);
        assert!(!matches!(state.waiting_for, WaitingFor::GameOver { .. }));
    }

    #[test]
    fn sba_archenemy_commander_ten_poison_eliminates_archenemy() {
        use crate::types::format::FormatConfig;

        // CR 904.13c: the archenemy loses individually at 10 poison.
        let mut state = GameState::new(FormatConfig::archenemy_commander(), 4, 42);
        state.players[0].poison_counters = 10;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[0].is_eliminated);
        assert!(!state.players[1].is_eliminated);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            }
        ));
    }

    #[test]
    fn sba_archenemy_commander_damage_21_to_hero_eliminates_team() {
        use crate::types::format::FormatConfig;
        use crate::types::game_state::CommanderDamageEntry;

        // CR 903.10a + CR 810.8a-via-904.13b: the dealt hero loses at 21
        // from one commander, and the team loses with them.
        let mut state = GameState::new(FormatConfig::archenemy_commander(), 4, 42);
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander: ObjectId(999),
            damage: 21,
        });
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(!state.players[0].is_eliminated);
        assert!(state.players[1].is_eliminated);
        assert!(state.players[2].is_eliminated);
        assert!(state.players[3].is_eliminated);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));
    }

    #[test]
    fn sba_archenemy_commander_damage_21_to_archenemy_ends_it() {
        use crate::types::format::FormatConfig;
        use crate::types::game_state::CommanderDamageEntry;

        let mut state = GameState::new(FormatConfig::archenemy_commander(), 4, 42);
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(0),
            commander: ObjectId(999),
            damage: 21,
        });
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[0].is_eliminated);
        assert!(!state.players[1].is_eliminated);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            }
        ));
    }

    #[test]
    fn sba_archenemy_commander_empty_draw_eliminates_hero_team() {
        use crate::types::format::FormatConfig;

        // CR 704.5b + CR 810.8a-via-904.13b: a hero drawing from empty
        // loses, and the cascade takes the team.
        let mut state = GameState::new(FormatConfig::archenemy_commander(), 4, 42);
        state.players[3].drew_from_empty_library = true;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(!state.players[0].is_eliminated);
        assert!(state.players[1].is_eliminated);
        assert!(state.players[2].is_eliminated);
        assert!(state.players[3].is_eliminated);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));
    }

    #[test]
    fn sba_2hg_team_survives_if_combined_life_positive() {
        // CR 810.9a: one teammate at 0 individual life does NOT lose the
        // team the game if the team's combined life total is still positive
        // — only the shared total matters, never an individual member's.
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.players[0].life = 0;
        state.players[1].life = 30;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(!state.players[0].is_eliminated);
        assert!(!state.players[1].is_eliminated);
        assert!(!matches!(state.waiting_for, WaitingFor::GameOver { .. }));
    }

    // --- Saga SBA tests ---

    fn create_saga(
        state: &mut GameState,
        card_id: CardId,
        owner: PlayerId,
        name: &str,
        final_chapter: u32,
    ) -> ObjectId {
        use crate::types::ability::{CounterTriggerFilter, TriggerDefinition};
        use crate::types::triggers::TriggerMode;

        let id = create_object(state, card_id, owner, name.to_string(), Zone::Battlefield);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Saga".to_string());
        obj.entered_battlefield_turn = Some(state.turn_number);
        // CR 715.2: add chapter triggers so final_chapter_number() works. The
        // `saga_chapter` provenance is what marks these as chapter abilities —
        // a bare lore threshold is not one (see `saga_chapter_numbers`).
        for ch in 1..=final_chapter {
            obj.trigger_definitions.push(
                TriggerDefinition::new(TriggerMode::CounterAdded)
                    .counter_filter(CounterTriggerFilter {
                        counter_type: CounterType::Lore,
                        threshold: Some(ch),
                    })
                    .saga_chapter(ch),
            );
        }
        id
    }

    #[test]
    fn saga_sacrificed_at_final_chapter() {
        let mut state = setup();
        let id = create_saga(&mut state, CardId(1), PlayerId(0), "Saga", 3);
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Lore, 3);
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(!state.battlefield.contains(&id));
        assert!(state.players[0].graveyard.contains(&id));
        assert!(events.iter().any(
            |e| matches!(e, GameEvent::PermanentSacrificed { object_id, .. } if *object_id == id)
        ));
    }

    #[test]
    fn saga_not_sacrificed_below_final() {
        let mut state = setup();
        let id = create_saga(&mut state, CardId(1), PlayerId(0), "Saga", 3);
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Lore, 2);
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(state.battlefield.contains(&id));
    }

    #[test]
    fn saga_not_sacrificed_with_chapter_on_stack() {
        use crate::types::ability::{Effect, ResolvedAbility};
        use crate::types::game_state::{StackEntry, StackEntryKind};

        let mut state = setup();
        let id = create_saga(&mut state, CardId(1), PlayerId(0), "Saga", 3);
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Lore, 3);

        // Put a chapter trigger from this saga on the stack
        state.stack.push_back(StackEntry {
            id: ObjectId(999),
            source_id: id,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: id,
                ability: Box::new(ResolvedAbility::new(
                    Effect::Unimplemented {
                        name: "chapter".into(),
                        description: None,
                    },
                    vec![],
                    id,
                    PlayerId(0),
                )),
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
        check_state_based_actions(&mut state, &mut events);

        // CR 715.4: Saga survives while chapter trigger is on the stack
        assert!(state.battlefield.contains(&id));
    }

    #[test]
    fn saga_not_sacrificed_with_pending_lore_event() {
        let mut state = setup();
        let id = create_saga(&mut state, CardId(1), PlayerId(0), "Saga", 3);
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Lore, 3);

        // Simulate a lore counter having just been added in this batch
        let mut events = vec![GameEvent::CounterAdded {
            object_id: id,
            counter_type: CounterType::Lore,
            count: 1,
            actor: PlayerId(0),
            instruction_lead: None,
            zone: None,
            battlefield_incarnation: Default::default(),
        }];

        check_state_based_actions(&mut state, &mut events);

        // CR 715.4 deferral: triggers haven't been placed yet
        assert!(state.battlefield.contains(&id));
    }

    /// CR 704.5s + CR 715.4: a chapter ability parked in the deferred queue has
    /// triggered but not yet left the stack, so its Saga is not sacrificed.
    #[test]
    fn saga_not_sacrificed_with_queued_chapter_trigger() {
        for queued in [true, false] {
            let mut state = setup();
            let id = create_saga(&mut state, CardId(1), PlayerId(0), "Saga", 3);
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .counters_mut(Reader::Outside)
                .insert(CounterType::Lore, 3);
            if queued {
                state.deferred_triggers =
                    crate::types::game_state::DeferredTriggerQueue::from_contexts_for_tests(
                        waiting_batch_for(id, PlayerId(0)),
                    );
            }

            let mut events = Vec::new();
            check_state_based_actions(&mut state, &mut events);

            assert_eq!(state.battlefield.contains(&id), queued, "queued={queued}");
        }
    }

    #[test]
    fn lethal_damage_prevented_by_regen_shield() {
        use crate::types::ability::{ReplacementDefinition, TargetFilter};
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            obj.set_damage_marked(3); // lethal

            // Add regeneration shield
            let shield = ReplacementDefinition::new(ReplacementEvent::Destroy)
                .valid_card(TargetFilter::SelfRef)
                .description("Regenerate".to_string())
                .regeneration_shield();
            obj.replacement_definitions.push(shield);
        }

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // CR 701.19a: Creature survives lethal damage via regeneration
        assert!(
            state.battlefield.contains(&id),
            "Creature with regen shield should survive lethal damage SBA"
        );
        // Damage cleared by regeneration
        let obj = state.objects.get(&id).unwrap();
        assert_eq!(
            obj.damage_marked(Reader::Outside),
            0,
            "Regeneration should remove damage"
        );
        assert!(obj.tapped, "Regeneration should tap the creature");
        // Shield consumed
        assert!(obj.replacement_definitions[0].is_consumed);
        // Regenerated event emitted
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::Regenerated { object_id } if *object_id == id)));
    }

    // --- CR 704.5b: Draw from empty library SBA tests ---

    #[test]
    fn sba_draw_from_empty_library_loses() {
        let mut state = setup();
        state.players[0].drew_from_empty_library = true;
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            }
        ));
        assert_eq!(
            player_losses_in(&events),
            [(
                PlayerId(0),
                BTreeSet::from([LossReason::DrewFromEmptyLibrary])
            )]
        );
    }

    #[test]
    fn sba_draw_from_empty_library_flag_not_set_survives() {
        let mut state = setup();
        // Flag not set — player should survive
        assert!(!state.players[0].drew_from_empty_library);
        let mut events = Vec::new();

        check_state_based_actions(&mut state, &mut events);

        assert!(!matches!(state.waiting_for, WaitingFor::GameOver { .. }));
    }

    /// CR 104.1 + CR 704.3: a game that has already ended never runs state-based
    /// actions. Regression for #10451: the winning resolution draws from an empty
    /// library (setting the CR 704.5b flag) and then wins the game; the terminal
    /// player-loss safety net must not turn that flag into a `PlayerLost` for the
    /// winner after `GameOver` is recorded.
    #[test]
    fn sba_terminal_player_loss_does_not_run_after_the_game_ended() {
        let mut state = setup();
        state.players[0].drew_from_empty_library = true;
        let mut events = Vec::new();

        // The win resolves while the draw flag is set: the opponent leaves and
        // the CR 104.1 result is recorded.
        crate::game::elimination::eliminate_players_simultaneously(
            &mut state,
            &[PlayerId(1)],
            LossReason::OpponentWon,
            &mut events,
        );
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::GameOver {
                    winner: Some(PlayerId(0))
                }
            ),
            "the winner is recorded before the terminal SBA net runs, got {:?}",
            state.waiting_for
        );
        assert!(state.game_end.is_some());
        let game_over_at = events
            .iter()
            .position(|event| matches!(event, GameEvent::GameOver { .. }))
            .expect("the win emitted GameOver");

        // The terminal player-loss safety net runs after the winning action.
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !state.players[0].is_eliminated,
            "the winner must not be eliminated by the empty-library flag its own win left behind"
        );
        assert!(
            !events[game_over_at..].iter().any(
                |event| matches!(event, GameEvent::PlayerLost { player_id, reasons: _ } if *player_id == PlayerId(0))
            ),
            "no PlayerLost for the winner after GameOver"
        );
    }

    // --- CR 704.5j: Legend rule choice tests ---

    #[test]
    fn sba_legend_rule_no_action_with_one_legend() {
        let mut state = setup();
        let id = create_creature(&mut state, CardId(1), PlayerId(0), "Thalia", 2, 1);
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .supertypes
            .push(Supertype::Legendary);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // Single legend — no choice needed
        assert!(!matches!(
            state.waiting_for,
            WaitingFor::ChooseLegend { .. }
        ));
        assert!(state.battlefield.contains(&id));
    }

    // --- CR 704.5j: Legend-rule exemption tests (Sakashima / Mirror Gallery class) ---

    /// Helper: put a legendary creature with the given name onto the battlefield
    /// under `owner`'s control.
    fn add_legendary(
        state: &mut GameState,
        card: CardId,
        owner: PlayerId,
        name: &str,
        turn: u32,
    ) -> ObjectId {
        let id = create_creature(state, card, owner, name, 2, 1);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.supertypes.push(Supertype::Legendary);
        obj.entered_battlefield_turn = Some(turn);
        id
    }

    /// Helper: add a permanent carrying a unified `RuleModExemption` static
    /// with the given action and `affected` scope (`None` = global, as on Mirror
    /// Gallery; a controller-scoped filter = Sakashima/Cadric, or Sanctum
    /// Lurker's "Planeswalkers you control").
    fn add_rule_mod_exemption(
        state: &mut GameState,
        owner: PlayerId,
        mode: StaticMode,
        affected: Option<TargetFilter>,
    ) -> ObjectId {
        use crate::types::ability::StaticDefinition;
        let id = create_object(
            state,
            CardId(200),
            owner,
            "Rule Mod Exemption".to_string(),
            Zone::Battlefield,
        );
        let mut def = StaticDefinition::new(mode);
        def.affected = affected;
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .static_definitions
            .push(def);
        id
    }

    /// Helper: add a permanent carrying the legend-rule action of the unified
    /// `RuleModExemption` static (`None` = global Mirror Gallery; a
    /// controller-scoped filter = Sakashima/Cadric class).
    fn add_legend_exemption(
        state: &mut GameState,
        owner: PlayerId,
        affected: Option<TargetFilter>,
    ) -> ObjectId {
        add_rule_mod_exemption(state, owner, LEGEND_RULE_EXEMPTION, affected)
    }

    /// CR 704.5j / CR 704.5i (B1): the exact-action presence gate must require
    /// the matching action even though both actions share
    /// `StaticModeKind::RuleModExemption`, and the transient clause stays
    /// outside the kind gate. Each leg uses a fresh state.
    #[test]
    fn sba_rule_mod_exemption_gate_is_action_exact() {
        use crate::parser::oracle_static::parse_static_line;

        let zero_mode_def = parse_static_line(
            "Planeswalkers you control aren't put into their owners' graveyards for having 0 loyalty.",
        )
        .expect("Sanctum Lurker's printed line must parse");
        assert_eq!(
            zero_mode_def.mode,
            StaticMode::RuleModExemption {
                action: RuleModExemptionAction::ZeroLoyalty,
            }
        );
        let legend_mode_def = parse_static_line("The \"legend rule\" doesn't apply.")
            .expect("Mirror Gallery's printed line must parse");
        assert_eq!(
            legend_mode_def.mode,
            StaticMode::RuleModExemption {
                action: RuleModExemptionAction::LegendRule,
            }
        );

        // (a) Wrong action only: a ZeroLoyalty carrier must not satisfy the
        // legend-rule gate, so the two same-name legendaries reach ChooseLegend
        // and the wrong action must not reach the per-object full static scan.
        let mut state = setup();
        add_legendary(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Isamaru, Hound of Konda",
            1,
        );
        add_legendary(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Isamaru, Hound of Konda",
            1,
        );
        add_rule_mod_exemption(
            &mut state,
            PlayerId(0),
            zero_mode_def.mode.clone(),
            zero_mode_def.affected.clone(),
        );
        crate::game::perf_counters::reset();
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        assert!(
            matches!(state.waiting_for, WaitingFor::ChooseLegend { .. }),
            "zero-loyalty carrier must leave the legend rule applying"
        );
        assert_eq!(
            crate::game::perf_counters::snapshot().legend_rule_mode_gate_scans,
            1,
            "legend-rule check must evaluate the mode gate once per call"
        );
        assert_eq!(
            crate::game::perf_counters::snapshot().static_full_scans,
            0,
            "a wrong-action carrier must not reach the exact check_static_ability full scan"
        );

        // (b) Matching action: a global LegendRule carrier exempts both
        // legendaries and reaches the exact full static scan (positive reach
        // guard).
        let mut state = setup();
        let id1 = add_legendary(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Isamaru, Hound of Konda",
            1,
        );
        let id2 = add_legendary(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Isamaru, Hound of Konda",
            1,
        );
        add_rule_mod_exemption(
            &mut state,
            PlayerId(0),
            legend_mode_def.mode.clone(),
            legend_mode_def.affected.clone(),
        );
        crate::game::perf_counters::reset();
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseLegend { .. }),
            "global LegendRule carrier must suppress the legend-rule choice"
        );
        assert!(state.battlefield.contains(&id1));
        assert!(state.battlefield.contains(&id2));
        assert_eq!(
            crate::game::perf_counters::snapshot().legend_rule_mode_gate_scans,
            1
        );
        assert!(
            crate::game::perf_counters::snapshot().static_full_scans > 0,
            "matching LegendRule action must reach the exact check_static_ability scan"
        );

        // (c) Zero-loyalty board: a LegendRule-only carrier is the wrong action
        // and the 0-loyalty planeswalker still dies; a matching ZeroLoyalty
        // carrier scoped to the controller's planeswalkers saves it.
        let mut state = setup();
        let pw = create_planeswalker(&mut state, CardId(1), PlayerId(0), "Jace", 0);
        add_rule_mod_exemption(
            &mut state,
            PlayerId(0),
            legend_mode_def.mode.clone(),
            legend_mode_def.affected.clone(),
        );
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        assert!(!state.battlefield.contains(&pw));
        assert!(state.players[0].graveyard.contains(&pw));

        let mut state = setup();
        let pw = create_planeswalker(&mut state, CardId(1), PlayerId(0), "Jace", 0);
        add_rule_mod_exemption(
            &mut state,
            PlayerId(0),
            zero_mode_def.mode.clone(),
            zero_mode_def.affected.clone(),
        );
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        assert!(state.battlefield.contains(&pw));
        assert!(!state.players[0].graveyard.contains(&pw));
    }

    fn pre_m14_format() -> FormatConfig {
        FormatConfig::for_custom_rules(&test_rules_with_legacy(LegacyRuleSet {
            legend_rule_scope: LegendRuleScope::PreM14AnyController,
            ..LegacyRuleSet::default()
        }))
    }

    /// Battlefield-origin `ZoneChanged` events for `id`:
    /// `(event_index, to, departure, co_departed)`.
    fn battlefield_departures(
        events: &[GameEvent],
        id: ObjectId,
    ) -> Vec<(usize, Zone, ZoneDeparture, Vec<ObjectId>)> {
        events
            .iter()
            .enumerate()
            .filter_map(|(index, event)| match event {
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Battlefield),
                    to,
                    record,
                } if *object_id == id => {
                    Some((index, *to, record.departure, record.co_departed.clone()))
                }
                _ => None,
            })
            .collect()
    }

    /// Oracle text (verbatim): Sakashima of a Thousand Faces —
    /// "The \"legend rule\" doesn't apply to permanents you control."
    /// Isamaru, Hound of Konda — vanilla legendary 2/2.
    fn sakashima_vs_two_isamaru(lethal_damage: u32) -> (GameState, ObjectId, ObjectId, ObjectId) {
        let mut state = setup();
        state.format_config = pre_m14_format();
        let sakashima_def =
            parse_static_line("The \"legend rule\" doesn't apply to permanents you control.")
                .expect("Sakashima of a Thousand Faces' printed line must parse");
        assert_eq!(
            sakashima_def.mode,
            StaticMode::RuleModExemption {
                action: RuleModExemptionAction::LegendRule,
            }
        );
        let carrier = create_creature(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Sakashima of a Thousand Faces",
            3,
            1,
        );
        {
            let obj = state.objects.get_mut(&carrier).unwrap();
            obj.card_types.supertypes.push(Supertype::Legendary);
            obj.static_definitions.push(sakashima_def);
            obj.set_damage_marked(lethal_damage);
        }
        let dup1 = create_creature(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Isamaru, Hound of Konda",
            2,
            2,
        );
        state
            .objects
            .get_mut(&dup1)
            .unwrap()
            .card_types
            .supertypes
            .push(Supertype::Legendary);
        let dup2 = create_creature(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Isamaru, Hound of Konda",
            2,
            2,
        );
        state
            .objects
            .get_mut(&dup2)
            .unwrap()
            .card_types
            .supertypes
            .push(Supertype::Legendary);
        crate::game::layers::evaluate_layers(&mut state);
        (state, carrier, dup1, dup2)
    }

    /// CR 704.3 + CR 704.5j + CR 704.5g: in the pre-M14 legend scope an exemption
    /// carrier that is lethally damaged at check start still exempts the
    /// same-name duplicates for that check; the carrier leaves alone in check 1
    /// and the duplicates go to the graveyard together in check 2.
    #[test]
    fn sba_pre_m14_legend_snapshot_freezes_check_start_exemptions() {
        // Primary: carrier has lethal damage and dies in check 1.
        let (mut state, carrier, dup1, dup2) = sakashima_vs_two_isamaru(1);
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        for id in [carrier, dup1, dup2] {
            assert_eq!(state.objects[&id].zone, Zone::Graveyard);
            assert!(state.players[0].graveyard.contains(&id));
        }
        let carrier_departures = battlefield_departures(&events, carrier);
        assert_eq!(carrier_departures.len(), 1);
        let (carrier_index, carrier_to, _, carrier_co) = &carrier_departures[0];
        assert_eq!(*carrier_to, Zone::Graveyard);
        assert!(
            carrier_co.is_empty(),
            "CR 704.3: the lethally damaged carrier must leave alone in check 1"
        );
        let dup1_departures = battlefield_departures(&events, dup1);
        let dup2_departures = battlefield_departures(&events, dup2);
        assert_eq!(dup1_departures.len(), 1);
        assert_eq!(dup2_departures.len(), 1);
        let (dup1_index, dup1_to, _, dup1_co) = &dup1_departures[0];
        let (dup2_index, dup2_to, _, dup2_co) = &dup2_departures[0];
        assert_eq!(*dup1_to, Zone::Graveyard);
        assert_eq!(*dup2_to, Zone::Graveyard);
        assert_eq!(dup1_co.len(), 1);
        assert_eq!(dup2_co.len(), 1);
        assert!(dup1_co.contains(&dup2));
        assert!(!dup1_co.contains(&carrier) && !dup1_co.contains(&dup1));
        assert!(dup2_co.contains(&dup1));
        assert!(!dup2_co.contains(&carrier) && !dup2_co.contains(&dup2));
        assert!(
            *carrier_index < *dup1_index && *carrier_index < *dup2_index,
            "CR 704.3: carrier leaves in check 1 before the duplicates leave in check 2"
        );

        // Paired positive control (a): carrier alive (no lethal damage) — all stay.
        let (mut state, carrier, dup1, dup2) = sakashima_vs_two_isamaru(0);
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        assert!(!matches!(
            state.waiting_for,
            WaitingFor::ChooseLegend { .. }
        ));
        for id in [carrier, dup1, dup2] {
            assert_eq!(state.objects[&id].zone, Zone::Battlefield);
            assert!(state.battlefield.contains(&id));
            assert_eq!(zone_changed_for(&events, id), 0);
        }

        // Paired positive control (b): no carrier — the pair leaves together in check 1.
        let mut state = setup();
        state.format_config = pre_m14_format();
        let is1 = add_legendary(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Isamaru, Hound of Konda",
            1,
        );
        let is2 = add_legendary(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Isamaru, Hound of Konda",
            1,
        );
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        for id in [is1, is2] {
            assert_eq!(state.objects[&id].zone, Zone::Graveyard);
            assert!(state.players[0].graveyard.contains(&id));
        }
        let is1_departures = battlefield_departures(&events, is1);
        let is2_departures = battlefield_departures(&events, is2);
        assert_eq!(is1_departures.len(), 1);
        assert_eq!(is2_departures.len(), 1);
        let (_, _, _, is1_co) = &is1_departures[0];
        let (_, _, _, is2_co) = &is2_departures[0];
        assert_eq!(is1_co.len(), 1);
        assert_eq!(is2_co.len(), 1);
        assert!(is1_co.contains(&is2) && !is1_co.contains(&is1));
        assert!(is2_co.contains(&is1) && !is2_co.contains(&is2));
    }

    /// CR 611.2c + CR 704.5j + B1: a Hall-of-Echoes-only board has no static
    /// `RuleModExemption { action: LegendRule }` carrier, yet the transient
    /// clause must still exempt both same-name legends, with the legend mode
    /// gate scanned exactly once per non-empty check and no static full scan.
    /// Oracle text (verbatim): Hall of Echoes's granted rule line is
    /// "The \"legend rule\" doesn't apply to permanents you control this turn."
    #[test]
    fn sba_rule_mod_exemption_gate_transient_only_hall_board() {
        use crate::types::ability::{ContinuousModification, Duration};

        let mut state = setup();
        let id1 = add_legendary(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Isamaru, Hound of Konda",
            1,
        );
        let id2 = add_legendary(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Isamaru, Hound of Konda",
            1,
        );
        // Reach guard: no object carries a static legend-rule exemption.
        assert!(
            state.objects.values().all(|obj| obj
                .static_definitions
                .iter_all()
                .all(|def| def.mode != LEGEND_RULE_EXEMPTION)),
            "reach guard: the board must have no static RuleModExemption carrier"
        );

        let hall_def =
            parse_static_line("The \"legend rule\" doesn't apply to permanents you control.")
                .expect("Hall of Echoes' granted rule line must parse");
        assert_eq!(hall_def.mode, LEGEND_RULE_EXEMPTION);
        let _ = state.add_transient_continuous_effect(
            ObjectId(9999),
            PlayerId(0),
            Duration::UntilEndOfTurn,
            hall_def.affected.clone().expect("Hall scope"),
            vec![ContinuousModification::AddStaticMode {
                mode: LEGEND_RULE_EXEMPTION,
            }],
            None,
        );
        crate::game::layers::evaluate_layers(&mut state);

        crate::game::perf_counters::reset();
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        let counters = crate::game::perf_counters::snapshot();

        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseLegend { .. }),
            "B1: the transient-only Hall exemption must suppress the legend-rule choice"
        );
        assert!(state.battlefield.contains(&id1));
        assert!(state.battlefield.contains(&id2));
        assert_eq!(state.objects[&id1].zone, Zone::Battlefield);
        assert_eq!(state.objects[&id2].zone, Zone::Battlefield);
        assert_eq!(
            counters.legend_rule_mode_gate_scans, 1,
            "CR 704.3: capture must evaluate the legend-rule gate once per non-empty check"
        );
        assert_eq!(
            counters.static_full_scans, 0,
            "a transient-only board must not reach the exact static full scan"
        );
        // Live authority (counter already read above: this call records a scan).
        assert!(legend_rule_exempt(&state, id1));
        assert!(legend_rule_exempt(&state, id2));
    }

    /// CR 704.5j + CR 704.3 + CR 604.1 + CR 611.2c: a Hall of Echoes transient
    /// legend-rule exemption on a board that also has Sanctum Lurker's static
    /// (a different `RuleModExemption` action, ZeroLoyalty) must keep both
    /// same-name legends and must not scan for a static legend-rule carrier per
    /// legendary candidate. The paired Mirror Gallery leg supplies a real
    /// static `LegendRule` carrier and proves the hoisted lookup runs exactly
    /// once for the check (base scanned once per legendary candidate).
    #[test]
    fn sba_hall_rule_exemption_with_lurker_static_does_not_scan_per_legend() {
        use crate::types::ability::{ContinuousModification, Duration};

        let lurker_def = parse_static_line(
            "Planeswalkers you control aren't put into their owners' graveyards for having 0 loyalty.",
        )
        .expect("Sanctum Lurker's printed line must parse");
        assert_eq!(lurker_def.mode, ZERO_LOYALTY_EXEMPTION);
        let hall_def =
            parse_static_line("The \"legend rule\" doesn't apply to permanents you control.")
                .expect("Hall of Echoes' granted rule line must parse");
        assert_eq!(hall_def.mode, LEGEND_RULE_EXEMPTION);

        // (a) Hall transient + Lurker ZeroLoyalty static: no static LegendRule
        // carrier exists, so the legend exemption must record zero full scans.
        let mut state = setup();
        let id1 = add_legendary(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Isamaru, Hound of Konda",
            1,
        );
        let id2 = add_legendary(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Isamaru, Hound of Konda",
            1,
        );
        let lurker = create_creature(&mut state, CardId(3), PlayerId(0), "Sanctum Lurker", 3, 2);
        state
            .objects
            .get_mut(&lurker)
            .unwrap()
            .static_definitions
            .push(lurker_def.clone());
        let _ = state.add_transient_continuous_effect(
            ObjectId(9999),
            PlayerId(0),
            Duration::UntilEndOfTurn,
            hall_def.affected.clone().expect("Hall scope"),
            vec![ContinuousModification::AddStaticMode {
                mode: LEGEND_RULE_EXEMPTION,
            }],
            None,
        );
        crate::game::layers::evaluate_layers(&mut state);
        assert!(
            state.objects.values().all(|obj| obj
                .static_definitions
                .iter_all()
                .all(|def| def.mode != LEGEND_RULE_EXEMPTION)),
            "reach guard: the board must have no static LegendRule carrier"
        );
        assert!(
            crate::game::functioning_abilities::static_kind_present(
                &state,
                StaticModeKind::RuleModExemption
            ),
            "reach guard: Lurker's ZeroLoyalty static makes the shared RuleModExemption kind present"
        );
        assert!(
            crate::game::functioning_abilities::any_functioning_static_mode(&state, |m| {
                m == &ZERO_LOYALTY_EXEMPTION
            }),
            "reach guard: Lurker's exact ZeroLoyalty static is functioning"
        );

        crate::game::perf_counters::reset();
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        let counters = crate::game::perf_counters::snapshot();
        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseLegend { .. }),
            "Hall's transient legend exemption must suppress the legend-rule choice"
        );
        for id in [id1, id2] {
            assert!(state.battlefield.contains(&id));
            assert_eq!(state.objects[&id].zone, Zone::Battlefield);
        }
        assert!(state.battlefield.contains(&lurker));
        assert_eq!(
            counters.legend_rule_mode_gate_scans, 1,
            "CR 704.3: capture must evaluate the legend-rule gate once per non-empty check"
        );
        assert_eq!(
            counters.static_full_scans, 0,
            "no static LegendRule carrier exists, so the legend exemption must not scan per candidate"
        );
        // Live authority (counter already read above: these calls record scans).
        assert!(legend_rule_exempt(&state, id1));
        assert!(legend_rule_exempt(&state, id2));

        // (b) Paired control: a functioning Mirror Gallery static carrier beside
        // the same Hall transient and Lurker static. The carrier lookup is
        // hoisted once for the check (positive reach guard for the instrument).
        let mut state = setup();
        let id1 = add_legendary(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Isamaru, Hound of Konda",
            1,
        );
        let id2 = add_legendary(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Isamaru, Hound of Konda",
            1,
        );
        let lurker = create_creature(&mut state, CardId(3), PlayerId(0), "Sanctum Lurker", 3, 2);
        state
            .objects
            .get_mut(&lurker)
            .unwrap()
            .static_definitions
            .push(lurker_def);
        let _ = state.add_transient_continuous_effect(
            ObjectId(9999),
            PlayerId(0),
            Duration::UntilEndOfTurn,
            hall_def.affected.clone().expect("Hall scope"),
            vec![ContinuousModification::AddStaticMode {
                mode: LEGEND_RULE_EXEMPTION,
            }],
            None,
        );
        let gallery_def = parse_static_line("The \"legend rule\" doesn't apply.")
            .expect("Mirror Gallery's printed line must parse");
        assert_eq!(gallery_def.mode, LEGEND_RULE_EXEMPTION);
        assert!(
            gallery_def.affected.is_none(),
            "Mirror Gallery's legend-rule exemption must be global"
        );
        let gallery = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Mirror Gallery".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&gallery).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.static_definitions.push(gallery_def);
        }
        crate::game::layers::evaluate_layers(&mut state);

        crate::game::perf_counters::reset();
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        let counters = crate::game::perf_counters::snapshot();
        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseLegend { .. }),
            "the combined static and transient legend exemptions must suppress the choice"
        );
        for id in [id1, id2] {
            assert!(state.battlefield.contains(&id));
            assert_eq!(state.objects[&id].zone, Zone::Battlefield);
        }
        assert!(state.battlefield.contains(&lurker));
        assert!(state.battlefield.contains(&gallery));
        assert_eq!(
            counters.legend_rule_mode_gate_scans, 1,
            "CR 704.3: capture must evaluate the legend-rule gate once per non-empty check"
        );
        assert_eq!(
            counters.static_full_scans, 1,
            "a functioning LegendRule static carrier is looked up once for the check, not once per legendary candidate"
        );
    }

    /// CR 704.5i + CR 704.3 + CR 604.1: the zero-loyalty branch hoists the
    /// Lurker static carrier lookup once per check for multiple 0-loyalty
    /// planeswalker candidates, and both candidates stay exempt.
    #[test]
    fn sba_zero_loyalty_snapshot_hoists_lurker_carriers_once() {
        let lurker_def = parse_static_line(
            "Planeswalkers you control aren't put into their owners' graveyards for having 0 loyalty.",
        )
        .expect("Sanctum Lurker's printed line must parse");
        assert_eq!(lurker_def.mode, ZERO_LOYALTY_EXEMPTION);

        let mut state = setup();
        let lurker = create_creature(&mut state, CardId(1), PlayerId(0), "Sanctum Lurker", 3, 2);
        state
            .objects
            .get_mut(&lurker)
            .unwrap()
            .static_definitions
            .push(lurker_def);
        let first = create_planeswalker(
            &mut state,
            CardId(2),
            PlayerId(0),
            "The Theorist, Jace Beleren",
            0,
        );
        let second = create_planeswalker(&mut state, CardId(3), PlayerId(0), "Jace Beleren", 0);
        crate::game::layers::evaluate_layers(&mut state);
        assert!(
            crate::game::functioning_abilities::static_kind_present(
                &state,
                StaticModeKind::RuleModExemption
            ),
            "reach guard: Lurker's ZeroLoyalty static makes the shared RuleModExemption kind present"
        );

        crate::game::perf_counters::reset();
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        let counters = crate::game::perf_counters::snapshot();

        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseLegend { .. }),
            "neither 0-loyalty planeswalker carries the Legendary supertype"
        );
        for id in [first, second] {
            assert!(state.battlefield.contains(&id));
            assert_eq!(state.objects[&id].zone, Zone::Battlefield);
        }
        assert!(state.battlefield.contains(&lurker));
        assert_eq!(
            counters.legend_rule_mode_gate_scans, 1,
            "CR 704.3: capture must evaluate the legend-rule gate once per non-empty check"
        );
        assert_eq!(
            counters.static_full_scans, 1,
            "the Lurker static carrier is looked up once for two 0-loyalty planeswalker candidates"
        );
    }

    /// Three-player FFA fixture under the pre-M14 legend scope.
    /// Oracle text (verbatim): Mirror Gallery — "The \"legend rule\" doesn't apply."
    fn three_player_board(
        p0_life: i32,
        with_gallery: bool,
    ) -> (GameState, Option<ObjectId>, ObjectId, ObjectId) {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
        state.format_config = pre_m14_format();
        let gallery = with_gallery.then(|| {
            let gallery_def = parse_static_line("The \"legend rule\" doesn't apply.")
                .expect("Mirror Gallery's printed line must parse");
            assert_eq!(
                gallery_def.mode,
                StaticMode::RuleModExemption {
                    action: RuleModExemptionAction::LegendRule,
                }
            );
            assert!(
                gallery_def.affected.is_none(),
                "Mirror Gallery's legend-rule exemption must be global"
            );
            let gallery = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Mirror Gallery".to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&gallery).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.static_definitions.push(gallery_def);
            gallery
        });
        let is1 = add_legendary(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Isamaru, Hound of Konda",
            1,
        );
        let is2 = add_legendary(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Isamaru, Hound of Konda",
            1,
        );
        state.players[0].life = p0_life;
        crate::game::layers::evaluate_layers(&mut state);
        (state, gallery, is1, is2)
    }

    /// CR 704.3 + CR 704.5a + CR 704.5j + CR 800.4a: a single SBA check uses
    /// the check-start battlefield, so Mirror Gallery is still present when
    /// P1's duplicate Isamaru are assessed in check 1 even though P0 loses and
    /// Mirror Gallery leaves the game in that same check. Check 2 recomputes
    /// without Mirror Gallery and both Isamaru leave together, grouped
    /// separately from P0's leaving permanent.
    #[test]
    fn sba_legend_snapshot_captures_before_player_elimination() {
        // Primary: P0 at 0 life with Mirror Gallery.
        let (mut state, gallery, is1, is2) = three_player_board(0, true);
        let gallery = gallery.expect("primary board has Mirror Gallery");
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[0].is_eliminated);
        assert!(!state.players[1].is_eliminated);
        assert!(!state.players[2].is_eliminated);
        assert!(
            !matches!(
                state.waiting_for,
                WaitingFor::GameOver { .. } | WaitingFor::ChooseLegend { .. }
            ),
            "two survivors remain and pre-M14 is choiceless, got {:?}",
            state.waiting_for
        );

        assert_eq!(state.objects[&gallery].zone, Zone::Exile);
        let gallery_departures = battlefield_departures(&events, gallery);
        assert_eq!(gallery_departures.len(), 1);
        let (gallery_index, gallery_to, gallery_departure, gallery_co) = &gallery_departures[0];
        assert_eq!(*gallery_to, Zone::Exile);
        assert_eq!(*gallery_departure, ZoneDeparture::LeftGame);
        assert!(
            gallery_co.is_empty(),
            "CR 704.3: Mirror Gallery leaves the game alone in check 1, got {gallery_co:?}"
        );

        for id in [is1, is2] {
            assert_eq!(state.objects[&id].zone, Zone::Graveyard);
            assert!(state.players[1].graveyard.contains(&id));
        }
        let is1_departures = battlefield_departures(&events, is1);
        let is2_departures = battlefield_departures(&events, is2);
        assert_eq!(is1_departures.len(), 1);
        assert_eq!(is2_departures.len(), 1);
        let (is1_index, is1_to, _, is1_co) = &is1_departures[0];
        let (is2_index, is2_to, _, is2_co) = &is2_departures[0];
        assert_eq!(*is1_to, Zone::Graveyard);
        assert_eq!(*is2_to, Zone::Graveyard);
        assert_eq!(is1_co.len(), 1);
        assert_eq!(is2_co.len(), 1);
        assert!(is1_co.contains(&is2) && !is1_co.contains(&is1) && !is1_co.contains(&gallery));
        assert!(is2_co.contains(&is1) && !is2_co.contains(&is2) && !is2_co.contains(&gallery));
        for co in [is1_co, is2_co] {
            assert!(
                !co.iter().any(|id| state
                    .objects
                    .get(id)
                    .is_some_and(|obj| obj.owner == PlayerId(0))),
                "check 2's Isamaru group must not include any P0 permanent"
            );
        }
        assert!(
            *gallery_index < *is1_index && *gallery_index < *is2_index,
            "CR 704.3: Mirror Gallery leaves in check 1 before the Isamaru pair leaves in check 2"
        );

        // Paired positive control (a): P0 alive with Mirror Gallery — all stay.
        let (mut state, gallery, is1, is2) = three_player_board(20, true);
        let gallery = gallery.expect("control board has Mirror Gallery");
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        assert_eq!(state.objects[&gallery].zone, Zone::Battlefield);
        assert_eq!(state.objects[&is1].zone, Zone::Battlefield);
        assert_eq!(state.objects[&is2].zone, Zone::Battlefield);
        assert!(state.battlefield.contains(&gallery));
        assert!(state.battlefield.contains(&is1) && state.battlefield.contains(&is2));
        for id in [gallery, is1, is2] {
            assert_eq!(zone_changed_for(&events, id), 0);
        }
        assert!(!matches!(
            state.waiting_for,
            WaitingFor::ChooseLegend { .. }
        ));
        assert!(state.players.iter().all(|player| !player.is_eliminated));

        // Paired positive control (b): P0 loses without Mirror Gallery — the
        // choiceless pre-M14 legend rule removes both Isamaru together.
        let (mut state, gallery, is1, is2) = three_player_board(0, false);
        assert!(gallery.is_none());
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        assert!(state.players[0].is_eliminated);
        assert!(!state.players[1].is_eliminated && !state.players[2].is_eliminated);
        assert!(!matches!(
            state.waiting_for,
            WaitingFor::GameOver { .. } | WaitingFor::ChooseLegend { .. }
        ));
        for id in [is1, is2] {
            assert_eq!(state.objects[&id].zone, Zone::Graveyard);
            assert!(state.players[1].graveyard.contains(&id));
        }
        let is1_departures = battlefield_departures(&events, is1);
        let is2_departures = battlefield_departures(&events, is2);
        assert_eq!(is1_departures.len(), 1);
        assert_eq!(is2_departures.len(), 1);
        let (_, _, _, is1_co) = &is1_departures[0];
        let (_, _, _, is2_co) = &is2_departures[0];
        assert_eq!(is1_co.len(), 1);
        assert_eq!(is2_co.len(), 1);
        assert!(is1_co.contains(&is2) && !is1_co.contains(&is1));
        assert!(is2_co.contains(&is1) && !is2_co.contains(&is2));
    }

    /// CR 704.5i + CR 109.5: public live `zero_loyalty_exempt` is live per
    /// call, exact-action, and scoped to planeswalkers controlled by the
    /// Sanctum Lurker controller. Oracle text (verbatim): "Planeswalkers you
    /// control aren't put into their owners' graveyards for having 0 loyalty."
    #[test]
    fn sba_zero_loyalty_exemption_authority_is_live_and_controller_scoped() {
        let lurker_def = parse_static_line(
            "Planeswalkers you control aren't put into their owners' graveyards for having 0 loyalty.",
        )
        .expect("Sanctum Lurker's printed line must parse");
        assert_eq!(lurker_def.mode, ZERO_LOYALTY_EXEMPTION);

        let mut state = setup();
        let carrier = create_creature(&mut state, CardId(1), PlayerId(0), "Sanctum Lurker", 3, 2);
        state
            .objects
            .get_mut(&carrier)
            .unwrap()
            .static_definitions
            .push(lurker_def);
        let p0_walker = create_planeswalker(
            &mut state,
            CardId(2),
            PlayerId(0),
            "The Theorist, Jace Beleren",
            0,
        );
        let p0_positive_walker = create_planeswalker(
            &mut state,
            CardId(3),
            PlayerId(0),
            "The Theorist, Jace Beleren",
            3,
        );
        let p1_walker = create_planeswalker(
            &mut state,
            CardId(4),
            PlayerId(1),
            "The Theorist, Jace Beleren",
            0,
        );
        let p0_creature = create_creature(&mut state, CardId(5), PlayerId(0), "Bear", 2, 2);
        crate::game::layers::evaluate_layers(&mut state);

        assert!(
            zero_loyalty_exempt(&state, p0_walker),
            "positive: P0's 0-loyalty planeswalker is exempt"
        );
        assert!(
            zero_loyalty_exempt(&state, p0_positive_walker),
            "the authority answers exemption, not a loyalty-zero predicate"
        );
        assert!(
            !zero_loyalty_exempt(&state, p1_walker),
            "CR 109.5: P1's planeswalker is outside the controller scope"
        );
        assert!(
            !zero_loyalty_exempt(&state, p0_creature),
            "wrong subject: a non-planeswalker is never exempt"
        );

        // Wrong action: a LegendRule-only carrier (Mirror Gallery's printed
        // line) must not exempt a 0-loyalty planeswalker.
        let legend_def = parse_static_line("The \"legend rule\" doesn't apply.")
            .expect("Mirror Gallery's printed line must parse");
        assert_eq!(legend_def.mode, LEGEND_RULE_EXEMPTION);
        let mut wrong_action_state = setup();
        add_rule_mod_exemption(
            &mut wrong_action_state,
            PlayerId(0),
            legend_def.mode.clone(),
            legend_def.affected.clone(),
        );
        let wrong_action_walker = create_planeswalker(
            &mut wrong_action_state,
            CardId(2),
            PlayerId(0),
            "The Theorist, Jace Beleren",
            0,
        );
        crate::game::layers::evaluate_layers(&mut wrong_action_state);
        assert!(
            !zero_loyalty_exempt(&wrong_action_state, wrong_action_walker),
            "wrong action: a LegendRule-only carrier must not satisfy ZeroLoyalty"
        );

        // No carrier: paired negative for the positive leg above.
        let mut no_carrier_state = setup();
        let no_carrier_walker = create_planeswalker(
            &mut no_carrier_state,
            CardId(1),
            PlayerId(0),
            "The Theorist, Jace Beleren",
            0,
        );
        crate::game::layers::evaluate_layers(&mut no_carrier_state);
        assert!(!zero_loyalty_exempt(&no_carrier_state, no_carrier_walker));

        // Live: once the carrier leaves the battlefield and layers refresh,
        // the same state's answer flips to false.
        state.battlefield.retain(|&id| id != carrier);
        {
            let obj = state.objects.get_mut(&carrier).unwrap();
            obj.zone = Zone::Graveyard;
        }
        state.players[0].graveyard.push_back(carrier);
        crate::game::layers::evaluate_layers(&mut state);
        assert!(
            !zero_loyalty_exempt(&state, p0_walker),
            "CR 704.5i: live authority must not cache; carrier gone flips the answer"
        );
    }

    fn add_creature_token(
        state: &mut GameState,
        owner: PlayerId,
        name: &str,
        legendary: bool,
    ) -> ObjectId {
        let id = create_creature(state, CardId(300), owner, name, 1, 1);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.is_token = true;
        if legendary {
            obj.card_types.supertypes.push(Supertype::Legendary);
        }
        id
    }

    #[test]
    fn sba_legend_rule_suppressed_for_creature_tokens_scope() {
        // CR 704.5j: The Master, Multiplied — duplicate legendary creature tokens
        // controlled by the exemption source's controller are not grouped.
        use crate::types::ability::FilterProp;
        let mut state = setup();
        let id1 = add_creature_token(&mut state, PlayerId(0), "The Doctor", true);
        let id2 = add_creature_token(&mut state, PlayerId(0), "The Doctor", true);
        add_legend_exemption(
            &mut state,
            PlayerId(0),
            Some(TargetFilter::Typed(
                TypedFilter::creature()
                    .properties(vec![FilterProp::Token])
                    .controller(ControllerRef::You),
            )),
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseLegend { .. }),
            "creature-token legend-rule exemption must suppress the choice"
        );
        assert!(state.battlefield.contains(&id1));
        assert!(state.battlefield.contains(&id2));
    }

    #[test]
    fn sba_legend_rule_suppressed_for_bare_tokens_scope() {
        // CR 704.5j: Cadric — duplicate legendary tokens (any type) exempt.
        use crate::types::ability::FilterProp;
        let mut state = setup();
        let id1 = add_creature_token(&mut state, PlayerId(0), "Cadric Token", true);
        let id2 = add_creature_token(&mut state, PlayerId(0), "Cadric Token", true);
        add_legend_exemption(
            &mut state,
            PlayerId(0),
            Some(TargetFilter::Typed(
                TypedFilter::permanent()
                    .properties(vec![FilterProp::Token])
                    .controller(ControllerRef::You),
            )),
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseLegend { .. }),
            "bare-token legend-rule exemption must suppress the choice"
        );
        assert!(state.battlefield.contains(&id1));
        assert!(state.battlefield.contains(&id2));
    }

    #[test]
    fn sba_legend_rule_suppressed_for_commanders_scope() {
        // CR 704.5j + CR 903.3: commander-scoped exemption.
        use crate::types::ability::FilterProp;
        let mut state = setup();
        let id1 = add_legendary(&mut state, CardId(10), PlayerId(0), "Kenrith", 1);
        let id2 = add_legendary(&mut state, CardId(11), PlayerId(0), "Kenrith", 2);
        state.objects.get_mut(&id1).unwrap().is_commander = true;
        state.objects.get_mut(&id2).unwrap().is_commander = true;
        add_legend_exemption(
            &mut state,
            PlayerId(0),
            Some(TargetFilter::Typed(
                TypedFilter::permanent()
                    .properties(vec![FilterProp::IsCommander])
                    .controller(ControllerRef::You),
            )),
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseLegend { .. }),
            "commander-scoped legend-rule exemption must suppress the choice"
        );
        assert!(state.battlefield.contains(&id1));
        assert!(state.battlefield.contains(&id2));
    }

    #[test]
    fn sba_legend_rule_suppressed_by_global_exemption() {
        // CR 704.5j: Mirror Gallery — "The legend rule doesn't apply." (global).
        let mut state = setup();
        let id1 = add_legendary(&mut state, CardId(1), PlayerId(0), "Thalia", 1);
        let id2 = add_legendary(&mut state, CardId(2), PlayerId(0), "Thalia", 2);
        add_legend_exemption(&mut state, PlayerId(0), None);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseLegend { .. }),
            "global legend-rule exemption must suppress the legend-rule choice"
        );
        assert!(state.battlefield.contains(&id1));
        assert!(state.battlefield.contains(&id2));
    }

    #[test]
    fn sba_legend_rule_suppressed_for_controller_scope() {
        // CR 704.5j: Sakashima of a Thousand Faces — "doesn't apply to permanents
        // you control." The controller keeps both same-name legendaries.
        let mut state = setup();
        let id1 = add_legendary(&mut state, CardId(1), PlayerId(0), "Sakashima", 1);
        let id2 = add_legendary(&mut state, CardId(2), PlayerId(0), "Sakashima", 2);
        add_legend_exemption(
            &mut state,
            PlayerId(0),
            Some(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::You),
            )),
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseLegend { .. }),
            "controller-scoped legend-rule exemption must suppress the choice for its controller"
        );
        assert!(state.battlefield.contains(&id1));
        assert!(state.battlefield.contains(&id2));
    }

    #[test]
    fn sba_legend_rule_still_applies_to_opponent_without_exemption() {
        // CR 704.5j: Sakashima's "permanents you control" exemption is controller
        // scoped — an opponent who controls two same-name legendaries is still
        // subject to the legend rule.
        let mut state = setup();
        // Player 0 controls Sakashima (the exemption source).
        add_legend_exemption(
            &mut state,
            PlayerId(0),
            Some(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::You),
            )),
        );
        // Player 1 controls two copies of the same legendary, with no exemption.
        let id1 = add_legendary(&mut state, CardId(1), PlayerId(1), "Atraxa", 1);
        let id2 = add_legendary(&mut state, CardId(2), PlayerId(1), "Atraxa", 2);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        match &state.waiting_for {
            WaitingFor::ChooseLegend {
                player, candidates, ..
            } => {
                assert_eq!(*player, PlayerId(1));
                assert!(candidates.contains(&id1));
                assert!(candidates.contains(&id2));
            }
            other => panic!("Expected ChooseLegend for opponent, got {:?}", other),
        }
    }

    #[test]
    fn sba_legend_rule_type_scoped_exemption_only_exempts_matching() {
        // CR 704.5j: Sliver Gravemother — "doesn't apply to Slivers you control."
        // Two same-name NON-Sliver legendaries are still collapsed by the rule.
        let mut state = setup();
        add_legendary(&mut state, CardId(1), PlayerId(0), "Sliver Overlord", 1);
        add_legendary(&mut state, CardId(2), PlayerId(0), "Sliver Overlord", 2);
        // The exemption only covers Slivers; the legendaries above have no subtype.
        add_legend_exemption(
            &mut state,
            PlayerId(0),
            Some(TargetFilter::Typed(
                TypedFilter::default()
                    .controller(ControllerRef::You)
                    .subtype("Sliver".to_string()),
            )),
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            matches!(state.waiting_for, WaitingFor::ChooseLegend { .. }),
            "type-scoped exemption must not exempt permanents outside its filter"
        );
    }

    // --- CR 704.5q: Counter cancellation tests ---

    #[test]
    fn counter_cancellation_removes_pairs() {
        let mut state = setup();
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 3);
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Minus1Minus1, 2);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        let obj = state.objects.get(&id).unwrap();
        assert_eq!(
            obj.counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            1,
            "Should have 1 +1/+1 counter remaining"
        );
        assert_eq!(
            obj.counters(Reader::Outside)
                .get(&CounterType::Minus1Minus1)
                .copied()
                .unwrap_or(0),
            0,
            "Should have 0 -1/-1 counters remaining"
        );
    }

    /// CR 704.5q: the annihilation goes through the counter-removal authority,
    /// so it emits exactly one `CounterRemoved` per kind, each carrying the
    /// cancelled amount N = min(+1/+1, -1/-1). Discriminator: before the SBA
    /// routed through `apply_counter_removal` it emitted no event.
    #[test]
    fn counter_cancellation_emits_one_removal_event_per_kind() {
        let mut state = setup();
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 3);
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Minus1Minus1, 2);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // Reach guard: the SBA annihilated the pairs.
        let obj = state.objects.get(&id).unwrap();
        assert_eq!(
            obj.counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(1)
        );
        assert!(!obj
            .counters(Reader::Outside)
            .contains_key(&CounterType::Minus1Minus1));

        let removals_of = |kind: CounterType| -> Vec<u32> {
            events
                .iter()
                .filter_map(|event| match event {
                    GameEvent::CounterRemoved {
                        object_id,
                        counter_type,
                        count,
                        ..
                    } if *object_id == id && *counter_type == kind => Some(*count),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(removals_of(CounterType::Plus1Plus1), vec![2]);
        assert_eq!(removals_of(CounterType::Minus1Minus1), vec![2]);
    }

    #[test]
    fn counter_cancellation_equal_counts() {
        let mut state = setup();
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 2);
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Minus1Minus1, 2);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        let obj = state.objects.get(&id).unwrap();
        assert!(
            !obj.counters(Reader::Outside)
                .contains_key(&CounterType::Plus1Plus1),
            "Both counter types should be fully removed"
        );
        assert!(!obj
            .counters(Reader::Outside)
            .contains_key(&CounterType::Minus1Minus1));
    }

    #[test]
    fn counter_cancellation_does_not_cancel_other_power_toughness_counters() {
        let mut state = setup();
        let id = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        let pt_counter = CounterType::PowerToughness {
            power: 0,
            toughness: -1,
        };
        let obj = state.objects.get_mut(&id).unwrap();
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);
        obj.counters_mut(Reader::Outside)
            .insert(pt_counter.clone(), 1);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        let obj = state.objects.get(&id).unwrap();
        assert_eq!(
            obj.counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(1)
        );
        assert_eq!(
            obj.counters(Reader::Outside).get(&pt_counter).copied(),
            Some(1)
        );
    }

    // --- CR 704.5d: Token cease-to-exist tests ---

    #[test]
    fn token_in_graveyard_ceases_to_exist() {
        let mut state = setup();
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Token".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id).unwrap().is_token = true;

        // Move token to graveyard
        let mut events = Vec::new();
        zones::move_to_zone(&mut state, id, Zone::Graveyard, &mut events);

        // Run SBAs
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !state.objects.contains_key(&id),
            "Token should be removed from objects"
        );
        assert!(
            !state.players[0].graveyard.contains(&id),
            "Token should be removed from graveyard"
        );
    }

    #[test]
    fn token_on_stack_survives_sba() {
        let mut state = setup();
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "CopyToken".to_string(),
            Zone::Stack,
        );
        state.objects.get_mut(&id).unwrap().is_token = true;

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.objects.contains_key(&id),
            "Token on stack should survive SBA"
        );
    }

    #[test]
    fn bare_same_id_spell_entry_does_not_prevent_off_zone_noncard_cleanup() {
        fn add_off_zone_noncard(
            state: &mut GameState,
            card_id: u64,
            name: &str,
            is_token: bool,
            is_copy: bool,
        ) -> ObjectId {
            let id = create_object(
                state,
                CardId(card_id),
                PlayerId(0),
                name.to_string(),
                Zone::Exile,
            );
            let object = state.objects.get_mut(&id).unwrap();
            object.is_token = is_token;
            object.is_copy = is_copy;
            id
        }

        fn push_spell_placeholder(state: &mut GameState, id: ObjectId, card_id: u64) {
            state.stack.push_back(StackEntry {
                id,
                source_id: id,
                controller: PlayerId(0),
                kind: StackEntryKind::Spell {
                    card_id: CardId(card_id),
                    ability: None,
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            });
        }

        let mut state = setup();
        let token = add_off_zone_noncard(&mut state, 1, "Orphan Token", true, false);
        let copy = add_off_zone_noncard(&mut state, 2, "Orphan Copy", false, true);
        push_spell_placeholder(&mut state, token, 1);
        push_spell_placeholder(&mut state, copy, 2);

        for id in [token, copy] {
            assert!(state.objects.contains_key(&id));
            assert_eq!(state.objects[&id].zone, Zone::Exile);
        }

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // CR 704.5d + CR 704.5e: Bare same-id spell entries do not establish a
        // live casting lifecycle, so both synthetic off-zone objects cease.
        for id in [token, copy] {
            assert!(
                !state.objects.contains_key(&id),
                "off-zone noncard object {id:?} must cease without its own PendingCast"
            );
        }
    }

    // --- CR 704.5e + CR 707.10a: Copy-of-a-card cease-to-exist tests ---

    /// A copy of a card (is_copy = true, is_token = false) resolving to the
    /// graveyard — as an `Effect::CastCopyOfCard` non-permanent spell copy does —
    /// must cease to exist as a state-based action. Revert probe: without the
    /// `copy_of_card_outside_battlefield_and_stack` filter arm, this copy persists
    /// forever as an orphan graveyard object (the original bug).
    #[test]
    fn copy_of_card_in_graveyard_ceases_to_exist() {
        let mut state = setup();
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "SpellCopy".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.is_copy = true;
            obj.is_token = false;
        }

        let mut events = Vec::new();
        zones::move_to_zone(&mut state, id, Zone::Graveyard, &mut events);
        events.clear();

        check_state_based_actions(&mut state, &mut events);

        assert!(
            !state.objects.contains_key(&id),
            "Copy of a card in the graveyard should cease to exist"
        );
        assert!(
            !state.players[0].graveyard.contains(&id),
            "Copy of a card should be removed from the graveyard"
        );
        // CR 400.7: ceasing to exist is not a zone change — no ZoneChanged event.
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::ZoneChanged { object_id, .. } if *object_id == id)),
            "SBA removal must not emit a ZoneChanged event for the ceased copy"
        );
    }

    /// The core negative: a real card (is_copy = false, is_token = false) in the
    /// graveyard must NOT be swept. Revert probe: an over-broad filter that removed
    /// any graveyard object would delete this and break every graveyard mechanic.
    #[test]
    fn real_card_in_graveyard_survives_sba() {
        let mut state = setup();
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "RealCard".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.is_copy = false;
            obj.is_token = false;
        }

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.objects.contains_key(&id),
            "A real card in the graveyard must not be swept by the copy SBA"
        );
    }

    /// Adjacent-zone hostile: a live copy of a card ON THE BATTLEFIELD must NOT be
    /// swept — CR 707.10f makes a permanent copy legal there. Revert probe: dropping
    /// the `Zone::Battlefield` carve-out in the predicate would delete it.
    #[test]
    fn copy_of_card_on_battlefield_survives_sba() {
        let mut state = setup();
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "BattlefieldCopy".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id).unwrap().is_copy = true;

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.objects.contains_key(&id),
            "A copy of a card on the battlefield must survive the SBA"
        );
    }

    /// Adjacent-zone hostile: a copy of a card ON THE STACK must NOT be swept —
    /// it is still resolving. Mirrors `token_on_stack_survives_sba`.
    #[test]
    fn copy_of_card_on_stack_survives_sba() {
        let mut state = setup();
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "StackCopy".to_string(),
            Zone::Stack,
        );
        state.objects.get_mut(&id).unwrap().is_copy = true;

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.objects.contains_key(&id),
            "A copy of a card on the stack must survive the SBA"
        );
    }

    // --- CR 104.3b: CantLoseTheGame SBA prevention tests ---

    /// Helper: add a permanent with CantLoseTheGame static affecting its controller.
    fn add_cant_lose_permanent(state: &mut GameState, owner: PlayerId) -> ObjectId {
        use crate::types::ability::StaticDefinition;
        let id = create_object(
            state,
            CardId(100),
            owner,
            "Platinum Angel".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id).unwrap().static_definitions.push(
            StaticDefinition::new(StaticMode::CantLoseTheGame).affected(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::You),
            )),
        );
        id
    }

    #[test]
    fn sba_cant_lose_prevents_life_elimination() {
        let mut state = setup();
        // Set player 0 to 0 life
        state.players[0].life = 0;
        // Add Platinum Angel for player 0
        add_cant_lose_permanent(&mut state, PlayerId(0));

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // Player 0 should NOT be eliminated
        assert!(
            !state.players[0].is_eliminated,
            "Player with CantLoseTheGame at 0 life should not be eliminated"
        );
        assert!(!state.eliminated_players.contains(&PlayerId(0)));
    }

    /// CR 104.3b + CR 114.4: `CantLoseTheGame` printed on a command-zone
    /// emblem (Gideon of the Trials' emblem: "… you can't lose the game …")
    /// functions from the command zone, so the loss-SBA skip honors it. RED
    /// when `player_has_cant_lose` scans only the battlefield. The unprotected
    /// opponent at 0 life IS eliminated — the live sibling proves the loss SBA
    /// executed (reach guard), and that the emblem's `You`-scoped `affected`
    /// filter protects only its controller.
    #[test]
    fn sba_cant_lose_from_command_zone_emblem() {
        use crate::types::ability::StaticDefinition;
        let mut state = setup();
        let id = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Gideon of the Trials Emblem".to_string(),
            Zone::Command,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.is_emblem = true;
        obj.static_definitions
            .push(StaticDefinition::new(StaticMode::CantLoseTheGame).affected(
                TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You)),
            ));
        state.players[0].life = 0;
        state.players[1].life = 0;

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !state.players[0].is_eliminated,
            "emblem-granted CantLoseTheGame must function from the command zone (CR 114.4)"
        );
        assert!(
            state.players[1].is_eliminated,
            "opponent of the emblem's controller is not protected (reach guard)"
        );
    }

    #[test]
    fn sba_cant_lose_prevents_draw_from_empty() {
        let mut state = setup();
        // Mark player 0 as having drawn from empty library
        state.players[0].drew_from_empty_library = true;
        // Add Platinum Angel for player 0
        add_cant_lose_permanent(&mut state, PlayerId(0));

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // Player 0 should NOT be eliminated
        assert!(
            !state.players[0].is_eliminated,
            "Player with CantLoseTheGame who drew from empty should not be eliminated"
        );
    }

    #[test]
    fn sba_cant_lose_prevents_poison_elimination() {
        let mut state = setup();
        // Give player 0 ten poison counters
        state.players[0].poison_counters = 10;
        // Add Platinum Angel for player 0
        add_cant_lose_permanent(&mut state, PlayerId(0));

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // Player 0 should NOT be eliminated
        assert!(
            !state.players[0].is_eliminated,
            "Player with CantLoseTheGame with 10 poison should not be eliminated"
        );
    }

    #[test]
    fn sba_cant_lose_does_not_affect_opponent() {
        let mut state = setup();
        // Set player 1 to 0 life
        state.players[1].life = 0;
        // Add Platinum Angel for player 0 — this should NOT protect player 1
        add_cant_lose_permanent(&mut state, PlayerId(0));

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // Player 1 SHOULD be eliminated (not protected)
        assert!(
            state.players[1].is_eliminated,
            "Opponent of CantLoseTheGame controller should still be eliminated"
        );
    }

    #[test]
    fn sba_simultaneous_life_loss_is_a_draw() {
        // CR 104.4a + CR 704.3: both players at <=0 life in one SBA check lose
        // simultaneously → the game is a DRAW (winner: None), not a win for the
        // player processed first.
        let mut state = setup();
        state.players[0].life = 0;
        state.players[1].life = 0;

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            matches!(state.waiting_for, WaitingFor::GameOver { winner: None }),
            "both players at 0 life simultaneously must be a draw, got {:?}",
            state.waiting_for
        );
    }

    #[test]
    fn sba_single_life_loss_yields_sole_winner() {
        // Only one player loses → the other wins (single-loser behavior intact).
        let mut state = setup();
        state.players[1].life = 0;

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::GameOver {
                    winner: Some(PlayerId(0))
                }
            ),
            "a single player at 0 life leaves the other as sole winner, got {:?}",
            state.waiting_for
        );
    }

    #[test]
    fn sba_mixed_life_and_poison_loss_is_a_draw() {
        use crate::types::log::{LogCategory, LogImportance, LogSegment, LogVisibility};

        // CR 704.3 + CR 104.4a: all applicable losses in this check happen
        // simultaneously; if both remaining players lose, the game is a draw.
        let mut state = setup();
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state.turn_number = 2;
        let p0 = PlayerId(0);
        let p1 = PlayerId(1);
        // CR 704.5a + CR 704.5b + CR 704.5c: life, an empty draw, and poison
        // are independent loss conditions; P0 meets two of them.
        state.players[0].life = 0;
        state.players[0].drew_from_empty_library = true;
        state.players[1].poison_counters = 10;
        let result = crate::game::engine::apply_as_current(&mut state, GameAction::PassPriority)
            .expect("priority pass must check state-based actions");

        assert_eq!(result.waiting_for, WaitingFor::GameOver { winner: None });
        let losses = player_losses_in(&result.events);
        assert_eq!(losses.len(), 2);
        assert!(losses.contains(&(
            p0,
            BTreeSet::from([LossReason::LifeTotal, LossReason::DrewFromEmptyLibrary])
        )));
        assert!(losses.contains(&(p1, BTreeSet::from([LossReason::Poison]))));
        for player in [p0, p1] {
            assert_eq!(
                result
                    .events
                    .iter()
                    .filter(|event| matches!(event, GameEvent::PlayerEliminated { player_id } if *player_id == player))
                    .count(),
                1,
                "the raw event still reaches consumers for {player:?}"
            );
        }

        let outcome_rows: Vec<_> = result
            .log_entries
            .iter()
            .filter(|entry| entry.category == LogCategory::Game)
            .collect();
        assert_eq!(
            outcome_rows.len(),
            3,
            "two losses and one draw: {outcome_rows:?}"
        );
        assert!(outcome_rows.iter().all(|row| {
            row.presentation.importance == LogImportance::Essential
                && row.presentation.visibility == LogVisibility::Public
        }));
        for (player, reason_row) in [
            (
                p0,
                " loses the game: life total at 0 or less; attempted to draw from an empty library",
            ),
            (p1, " loses the game: poison limit reached"),
        ] {
            assert!(
                outcome_rows.iter().any(|row| matches!(
                    row.segments.as_slice(),
                    [LogSegment::PlayerName { player_id, .. }, LogSegment::Text(text)]
                        if *player_id == player && text == reason_row
                )),
                "missing {player:?}{reason_row}: {outcome_rows:?}"
            );
        }
        assert!(outcome_rows.iter().any(|row| matches!(
            row.segments.as_slice(),
            [LogSegment::Text(text)] if text == "Game over — Draw"
        )));
    }

    /// CR 104.3 + CR 704.5b + CR 611.1: Spell-applied transient continuous
    /// effects (Everybody Lives!: "Players can't lose the game ... this turn.")
    /// bound to a specific player via `SpecificPlayer { id }` must also block
    /// draw-from-empty elimination, mirroring the permanent-source path. This
    /// covers the bug where attempting to draw on an empty library caused a
    /// player to lose despite Everybody Lives! resolving on the same turn.
    #[test]
    fn sba_cant_lose_tce_prevents_draw_from_empty() {
        use crate::types::ability::{ContinuousModification, Duration};
        let mut state = setup();
        state.players[0].drew_from_empty_library = true;

        // Install a TCE that grants CantLoseTheGame to player 0 — matches the
        // shape `register_transient_effect` creates when resolving the
        // GenericEffect emitted for "Players can't lose the game this turn".
        state.add_transient_continuous_effect(
            crate::types::identifiers::ObjectId(999),
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: PlayerId(0) },
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::CantLoseTheGame,
            }],
            None,
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !state.players[0].is_eliminated,
            "Player covered by spell-applied CantLoseTheGame TCE must not be \
             eliminated by draw-from-empty SBA"
        );
        assert!(!state.eliminated_players.contains(&PlayerId(0)));
    }

    /// Unit 2, site #19 (multi-authority): `player_has_cant_lose` gates ONLY its
    /// battlefield `CantLoseTheGame` scan behind the O(1) presence index, via a
    /// short-circuit conjunction, and leaves the `transient_grants_static_mode_to_player`
    /// authority below untouched. With the index PRECISE and absent (post-flush, zero
    /// battlefield statics) but an active TCE granting CantLoseTheGame to P0, the
    /// predicate must still return `true` — proving the gate did NOT early-return and
    /// suppress the transient authority. A wrong `if !static_kind_present { return false }`
    /// flips this. The battlefield scan is skipped (0 recorded full scans), and the
    /// negative reach-guard (P1, no grant) proves the positive is non-vacuous.
    #[test]
    fn cant_lose_tce_survives_precise_battlefield_gate() {
        use crate::types::ability::{ContinuousModification, Duration};
        let mut state = setup();
        state.add_transient_continuous_effect(
            crate::types::identifiers::ObjectId(999),
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: PlayerId(0) },
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::CantLoseTheGame,
            }],
            None,
        );
        // Flush makes the presence index PRECISE: no battlefield CantLoseTheGame static
        // exists, so `static_kind_present` is false and the battlefield scan is skipped.
        layers::evaluate_layers(&mut state);

        crate::game::perf_counters::reset();
        let p0_cant_lose = player_has_cant_lose(&state, PlayerId(0));
        let scans = crate::game::perf_counters::snapshot().static_full_scans;

        assert!(
            p0_cant_lose,
            "transient-granted CantLoseTheGame must survive the battlefield-static gate (revert-failing)"
        );
        assert_eq!(
            scans, 0,
            "the precise-absent index must skip the battlefield scan; only the TCE authority answers"
        );
        // Negative reach-guard: a player with no grant is not protected — the true above
        // is a real grant, not a blanket pass.
        assert!(
            !player_has_cant_lose(&state, PlayerId(1)),
            "a player with neither authority is not protected"
        );

        // Production path: draw-from-empty SBA must not eliminate the TCE-covered player.
        state.players[0].drew_from_empty_library = true;
        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        assert!(
            !state.players[0].is_eliminated,
            "TCE-covered player must not be eliminated by the draw-from-empty SBA"
        );
    }

    // --- CR 702.131b: Ascend / city's blessing grant SBA ---

    fn add_ascend_permanent(state: &mut GameState, owner: PlayerId, name: &str) -> ObjectId {
        let id = create_creature(state, CardId(9001), owner, name, 2, 2);
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .keywords
            .push(crate::types::keywords::Keyword::Ascend);
        id
    }

    fn add_filler_permanent(state: &mut GameState, owner: PlayerId, name: &str) -> ObjectId {
        create_creature(state, CardId(9002), owner, name, 1, 1)
    }

    fn add_storied_permanent(state: &mut GameState, owner: PlayerId) -> ObjectId {
        let id = create_creature(state, CardId(9003), owner, "Storied", 1, 1);
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .keywords
            .push(crate::types::keywords::Keyword::Storied);
        id
    }

    #[test]
    fn storied_grants_enduring_story_for_each_historic_leg_and_latches() {
        let mut state = setup();
        add_storied_permanent(&mut state, PlayerId(0));

        let legendary = add_filler_permanent(&mut state, PlayerId(0), "Legendary");
        state
            .objects
            .get_mut(&legendary)
            .unwrap()
            .card_types
            .supertypes
            .push(Supertype::Legendary);
        let artifact = add_filler_permanent(&mut state, PlayerId(0), "Artifact");
        state
            .objects
            .get_mut(&artifact)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);
        let saga = add_filler_permanent(&mut state, PlayerId(0), "Saga");
        state
            .objects
            .get_mut(&saga)
            .unwrap()
            .card_types
            .subtypes
            .push("Saga".into());

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        assert!(state.enduring_story.contains(&PlayerId(0)));
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::EnduringStoryGained {
                player_id: PlayerId(0)
            }
        )));

        state
            .battlefield
            .retain(|id| *id != legendary && *id != artifact && *id != saga);
        let mut later_events = Vec::new();
        check_state_based_actions(&mut state, &mut later_events);
        assert!(state.enduring_story.contains(&PlayerId(0)));
    }

    #[test]
    fn storied_requires_live_storied_and_three_live_historic_permanents() {
        let mut state = setup();
        let storied = add_storied_permanent(&mut state, PlayerId(0));
        for index in 0..3 {
            let historic =
                add_filler_permanent(&mut state, PlayerId(0), &format!("Historic{index}"));
            state
                .objects
                .get_mut(&historic)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Artifact);
        }
        state.objects.get_mut(&storied).unwrap().phase_status =
            crate::game::game_object::PhaseStatus::PhasedOut {
                cause: crate::game::game_object::PhaseOutCause::Directly,
            };

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        assert!(!state.enduring_story.contains(&PlayerId(0)));

        state.objects.get_mut(&storied).unwrap().phase_status =
            crate::game::game_object::PhaseStatus::PhasedIn;
        state.battlefield.pop_back();
        check_state_based_actions(&mut state, &mut events);
        assert!(!state.enduring_story.contains(&PlayerId(0)));
    }

    #[test]
    fn storied_requires_a_storied_permanent() {
        let mut state = setup();
        for index in 0..3 {
            let historic =
                add_filler_permanent(&mut state, PlayerId(0), &format!("Historic{index}"));
            state
                .objects
                .get_mut(&historic)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Artifact);
        }

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        assert!(!state.enduring_story.contains(&PlayerId(0)));
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::EnduringStoryGained { .. })));
    }

    #[test]
    fn ascend_nine_permanents_no_blessing() {
        let mut state = setup();
        add_ascend_permanent(&mut state, PlayerId(0), "Tendershoot");
        for i in 0..8 {
            add_filler_permanent(&mut state, PlayerId(0), &format!("Filler{i}"));
        }

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(!state.city_blessing.contains(&PlayerId(0)));
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::CityBlessingGained { .. })));
    }

    #[test]
    fn ascend_ten_permanents_grants_blessing() {
        let mut state = setup();
        add_ascend_permanent(&mut state, PlayerId(0), "Tendershoot");
        for i in 0..9 {
            add_filler_permanent(&mut state, PlayerId(0), &format!("Filler{i}"));
        }

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.city_blessing.contains(&PlayerId(0)));
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::CityBlessingGained {
                player_id: PlayerId(0)
            }
        )));
    }

    #[test]
    fn ascend_blessing_is_one_way_latch() {
        let mut state = setup();
        let ascender = add_ascend_permanent(&mut state, PlayerId(0), "Tendershoot");
        let fillers: Vec<ObjectId> = (0..9)
            .map(|i| add_filler_permanent(&mut state, PlayerId(0), &format!("Filler{i}")))
            .collect();

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);
        assert!(state.city_blessing.contains(&PlayerId(0)));

        // Drop back below 10 permanents by moving fillers off the battlefield.
        for id in fillers.iter().take(5) {
            state.battlefield.retain(|bid| bid != id);
        }
        assert_eq!(
            designation_status(
                &designation_statuses(&state, &state.battlefield_phased_in_ids()),
                PlayerId(0)
            )
            .permanents,
            5
        );

        let mut events2 = Vec::new();
        check_state_based_actions(&mut state, &mut events2);

        // Blessing persists (CR 702.131b — "for the rest of the game").
        assert!(state.city_blessing.contains(&PlayerId(0)));
        let _ = ascender; // silence unused binding — source is still on battlefield.
    }

    #[test]
    fn ascend_no_ascend_permanent_no_blessing() {
        let mut state = setup();
        // Ten permanents, none with Ascend.
        for i in 0..10 {
            add_filler_permanent(&mut state, PlayerId(0), &format!("Filler{i}"));
        }

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(!state.city_blessing.contains(&PlayerId(0)));
    }

    #[test]
    fn ascend_blessing_marks_layers_dirty() {
        let mut state = setup();
        add_ascend_permanent(&mut state, PlayerId(0), "Tendershoot");
        for i in 0..9 {
            add_filler_permanent(&mut state, PlayerId(0), &format!("Filler{i}"));
        }
        state.layers_dirty = crate::types::game_state::LayersDirty::Clean;

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        // CR 702.131d: continuous effects reapply after grant — layers must re-evaluate.
        assert!(state.layers_dirty.is_dirty() || state.city_blessing.contains(&PlayerId(0)));
        assert!(state.city_blessing.contains(&PlayerId(0)));
    }

    // --- CR 704.5y: Role uniqueness SBA ---

    fn create_role_token(
        state: &mut GameState,
        card_id: CardId,
        controller: PlayerId,
        owner: PlayerId,
        name: &str,
        host: ObjectId,
        timestamp: u64,
    ) -> ObjectId {
        let id = create_object(state, card_id, owner, name.to_string(), Zone::Battlefield);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.controller = controller;
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Aura".to_string());
        obj.card_types.subtypes.push("Role".to_string());
        obj.attached_to = Some(host.into());
        obj.timestamp = timestamp;
        // Mirror the host's attachments list so dependent SBAs (lethal damage,
        // unattached aura cleanup) see a consistent attachment graph.
        if let Some(h) = state.objects.get_mut(&host) {
            h.attachments.push(id);
        }
        id
    }

    #[test]
    fn sba_role_uniqueness_keeps_newest_same_controller() {
        // CR 704.5y: same player puts two Roles on the same creature → newest survives.
        let mut state = setup();
        let creature = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        let older = create_role_token(
            &mut state,
            CardId(2),
            PlayerId(0),
            PlayerId(0),
            "Royal",
            creature,
            10,
        );
        let newer = create_role_token(
            &mut state,
            CardId(3),
            PlayerId(0),
            PlayerId(0),
            "Cursed",
            creature,
            20,
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !state.battlefield.contains(&older),
            "older Role must leave the battlefield"
        );
        assert!(
            state.players[0].graveyard.contains(&older),
            "older Role must go to its owner's graveyard"
        );
        assert!(
            state.battlefield.contains(&newer),
            "newest Role must survive — name does not matter for grouping"
        );
    }

    #[test]
    fn sba_role_uniqueness_per_controller_not_per_creature() {
        // CR 303.7a: grouping is per Role-controller. Two Roles on one
        // creature controlled by different players are both legal.
        let mut state = setup();
        let creature = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        let role_p0 = create_role_token(
            &mut state,
            CardId(2),
            PlayerId(0),
            PlayerId(0),
            "Royal",
            creature,
            10,
        );
        let role_p1 = create_role_token(
            &mut state,
            CardId(3),
            PlayerId(1),
            PlayerId(1),
            "Wicked",
            creature,
            20,
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.battlefield.contains(&role_p0),
            "P0's Role survives — P1's Role is in a different group"
        );
        assert!(
            state.battlefield.contains(&role_p1),
            "P1's Role survives — different controller from P0's Role"
        );
    }

    #[test]
    fn sba_role_uniqueness_three_roles_keep_newest_only() {
        // CR 704.5y: with N>2, only the most-recent timestamp survives.
        let mut state = setup();
        let creature = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        let r1 = create_role_token(
            &mut state,
            CardId(2),
            PlayerId(0),
            PlayerId(0),
            "Royal",
            creature,
            10,
        );
        let r2 = create_role_token(
            &mut state,
            CardId(3),
            PlayerId(0),
            PlayerId(0),
            "Cursed",
            creature,
            20,
        );
        let r3 = create_role_token(
            &mut state,
            CardId(4),
            PlayerId(0),
            PlayerId(0),
            "Monster",
            creature,
            30,
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !state.battlefield.contains(&r1) && state.players[0].graveyard.contains(&r1),
            "oldest Role goes to graveyard"
        );
        assert!(
            !state.battlefield.contains(&r2) && state.players[0].graveyard.contains(&r2),
            "middle Role goes to graveyard"
        );
        assert!(state.battlefield.contains(&r3), "newest Role survives");
    }

    #[test]
    fn sba_role_uniqueness_single_role_unaffected() {
        // CR 704.5y: with only one Role on the host, the SBA does nothing.
        let mut state = setup();
        let creature = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        let role = create_role_token(
            &mut state,
            CardId(2),
            PlayerId(0),
            PlayerId(0),
            "Royal",
            creature,
            10,
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.battlefield.contains(&role));
        assert!(state.players[0].graveyard.is_empty());
    }

    // --- CR 704.5k: World rule SBA ---

    /// Helper: put a permanent with the world supertype onto the battlefield
    /// under `owner`'s control with an explicit timestamp (time held). Modeled
    /// on `add_legendary` — an enchantment host is fine; `world` applies to any
    /// permanent type.
    fn add_world(
        state: &mut GameState,
        card: CardId,
        owner: PlayerId,
        name: &str,
        timestamp: u64,
    ) -> ObjectId {
        let id = create_object(state, card, owner, name.to_string(), Zone::Battlefield);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.supertypes.push(Supertype::World);
        obj.timestamp = timestamp;
        id
    }

    #[test]
    fn sba_world_rule_keeps_newest_of_two() {
        // (a) CR 704.5k: two worlds — the older (lower timestamp = held longer)
        // goes to the graveyard; the newer survives.
        let mut state = setup();
        let older = add_world(&mut state, CardId(1), PlayerId(0), "The Abyss", 10);
        let newer = add_world(&mut state, CardId(2), PlayerId(0), "Nether Void", 20);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !state.battlefield.contains(&older) && state.players[0].graveyard.contains(&older),
            "older world (held longer) goes to its owner's graveyard"
        );
        assert!(
            state.battlefield.contains(&newer),
            "newest world (shortest time held) survives"
        );
    }

    #[test]
    fn sba_world_rule_three_keeps_newest_only() {
        // (b) CR 704.5k: with N>2, only the single highest timestamp survives.
        let mut state = setup();
        let w1 = add_world(&mut state, CardId(1), PlayerId(0), "Living Plane", 5);
        let w2 = add_world(&mut state, CardId(2), PlayerId(0), "The Abyss", 10);
        let w3 = add_world(&mut state, CardId(3), PlayerId(0), "Nether Void", 20);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !state.battlefield.contains(&w1) && state.players[0].graveyard.contains(&w1),
            "oldest world goes to graveyard"
        );
        assert!(
            !state.battlefield.contains(&w2) && state.players[0].graveyard.contains(&w2),
            "middle world goes to graveyard"
        );
        assert!(state.battlefield.contains(&w3), "newest world survives");
    }

    #[test]
    fn sba_world_rule_tie_kills_all() {
        // (c) CR 704.5k tie twist: two worlds with the SAME newest timestamp —
        // neither has held it strictly the shortest, so BOTH die. This is the
        // revert-failing guard for the tie branch: an impl that always keeps the
        // max-timestamp survivor would leave one on the battlefield.
        let mut state = setup();
        let a = add_world(&mut state, CardId(1), PlayerId(0), "The Abyss", 20);
        let b = add_world(&mut state, CardId(2), PlayerId(0), "Nether Void", 20);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !state.battlefield.contains(&a) && state.players[0].graveyard.contains(&a),
            "tied world A dies"
        );
        assert!(
            !state.battlefield.contains(&b) && state.players[0].graveyard.contains(&b),
            "tied world B dies — on a tie for newest, all are put into graveyards"
        );
    }

    #[test]
    fn sba_world_rule_tie_kills_all_including_older() {
        // (c-variant) CR 704.5k: 3 worlds with timestamps 5, 20, 20 — the tie at
        // the newest timestamp means ALL three die, including the strictly older
        // one. Proves the tie branch dooms the whole group, not just the tied pair.
        let mut state = setup();
        let old = add_world(&mut state, CardId(1), PlayerId(0), "Living Plane", 5);
        let a = add_world(&mut state, CardId(2), PlayerId(0), "The Abyss", 20);
        let b = add_world(&mut state, CardId(3), PlayerId(0), "Nether Void", 20);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        for (id, label) in [(old, "older"), (a, "tied A"), (b, "tied B")] {
            assert!(
                !state.battlefield.contains(&id) && state.players[0].graveyard.contains(&id),
                "{label} world dies when the newest timestamp is tied"
            );
        }
    }

    #[test]
    fn sba_world_rule_single_world_unaffected() {
        // (d) CR 704.5k: with only one world permanent, the rule ("two or more")
        // does nothing — len < 2 early return.
        let mut state = setup();
        let only = add_world(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Concordant Crossroads",
            10,
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.battlefield.contains(&only), "lone world is untouched");
        assert!(state.players[0].graveyard.is_empty());
    }

    #[test]
    fn sba_world_rule_is_global_across_controllers() {
        // (e) CR 704.5k: the world rule is GLOBAL — no controller qualifier.
        // Two worlds owned/controlled by different players still form one group;
        // the older (P0's) dies and P1's newer one survives regardless of
        // controller. A per-player impl (like the legend rule) would keep both —
        // this is the revert-failing guard for global scope.
        let mut state = setup();
        let p0_older = add_world(&mut state, CardId(1), PlayerId(0), "The Abyss", 10);
        let p1_newer = add_world(&mut state, CardId(2), PlayerId(1), "Nether Void", 20);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !state.battlefield.contains(&p0_older)
                && state.players[0].graveyard.contains(&p0_older),
            "P0's older world dies even though it's the only world its controller has"
        );
        assert!(
            state.battlefield.contains(&p1_newer),
            "P1's newer world survives — global group, not per-player"
        );
    }

    #[test]
    fn sba_world_rule_is_choiceless() {
        // (f) CR 704.5k: the world rule is choiceless — unlike the legend rule it
        // never pauses for a player selection. A single check_state_based_actions
        // call resolves it fully with no ChooseLegend/choice WaitingFor pause.
        let mut state = setup();
        let older = add_world(&mut state, CardId(1), PlayerId(0), "The Abyss", 10);
        let newer = add_world(&mut state, CardId(2), PlayerId(0), "Nether Void", 20);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseLegend { .. }),
            "world rule must not pause for a legend/choice selection"
        );
        // Resolved in one call: older dead, newer alive — no pending pause.
        assert!(!state.battlefield.contains(&older) && state.battlefield.contains(&newer));
    }

    #[test]
    fn sba_world_rule_zero_worlds_noop() {
        // (g) CR 704.5k: a populated battlefield with no world permanents is a
        // no-op for the world rule.
        let mut state = setup();
        let bear = create_creature(&mut state, CardId(1), PlayerId(0), "Bear", 2, 2);
        let wall = create_creature(&mut state, CardId(2), PlayerId(1), "Wall", 0, 4);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.battlefield.contains(&bear));
        assert!(state.battlefield.contains(&wall));
        assert!(state.players[0].graveyard.is_empty());
        assert!(state.players[1].graveyard.is_empty());
    }

    /// Helper: create a permanent that PRINTS the world supertype — world lives
    /// in `base_card_types.supertypes` (CR 205.4b: supertypes are intrinsic),
    /// so `world_acquisition_timestamp` returns the entry timestamp directly.
    fn add_printed_world(
        state: &mut GameState,
        card: CardId,
        owner: PlayerId,
        name: &str,
        timestamp: u64,
    ) -> ObjectId {
        let id = create_object(state, card, owner, name.to_string(), Zone::Battlefield);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.supertypes.push(Supertype::World);
        // CR 613.7d: printed world is discriminated on the BASE characteristics.
        obj.base_card_types.core_types.push(CoreType::Enchantment);
        obj.base_card_types.supertypes.push(Supertype::World);
        obj.timestamp = timestamp;
        id
    }

    /// Helper: create a non-world enchantment `recipient` (entering at
    /// `entry_ts`) and a separate static source `grantor` (entering at
    /// `grant_ts`) that continuously grants `AddSupertype { World }` to that
    /// specific recipient. Returns `(recipient, grantor)`. The grant is backed by
    /// a REAL `StaticDefinition` on both `static_definitions` and
    /// `base_static_definitions`, so `collect_shared_active_continuous_effects`
    /// yields it and `world_acquisition_timestamp` takes the granted branch.
    #[allow(clippy::too_many_arguments)]
    fn add_granted_world(
        state: &mut GameState,
        recipient_card: CardId,
        grantor_card: CardId,
        owner: PlayerId,
        recipient_name: &str,
        grantor_name: &str,
        entry_ts: u64,
        grant_ts: u64,
    ) -> (ObjectId, ObjectId) {
        use crate::types::ability::{ContinuousModification, StaticDefinition, TargetFilter};

        let recipient = create_object(
            state,
            recipient_card,
            owner,
            recipient_name.to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&recipient).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.timestamp = entry_ts;
        }

        let grantor = create_object(
            state,
            grantor_card,
            owner,
            grantor_name.to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&grantor).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.timestamp = grant_ts;
            let def = StaticDefinition::continuous()
                .affected(TargetFilter::SpecificObject { id: recipient })
                .modifications(vec![ContinuousModification::AddSupertype {
                    supertype: Supertype::World,
                }]);
            obj.static_definitions.push(def.clone());
            // Both slots so the effect survives any base/derived re-derivation.
            std::sync::Arc::make_mut(&mut obj.base_static_definitions).push(def);
        }

        (recipient, grantor)
    }

    #[test]
    fn sba_world_rule_granted_world_is_newer_than_printed_world() {
        // CR 613.7a (discriminating HIGH guard): the world rule orders by TIME
        // HELD the world supertype, not battlefield-entry time.
        //   P1: printed world, enters T=20  → acq = 20 (CR 613.7d).
        //   P2: non-world enchantment enters T=5, GAINS world via source S
        //       entering T=30 → acq = max(5, 30) = 30 (CR 613.7a).
        // Shortest time held = highest acquisition = P2 → P2 survives, P1 dies.
        //
        // REVERT-FAILING: the old impl used obj.timestamp (entry time): acq(P1)=20,
        // acq(P2)=5, so it would kill P2 and keep P1 — the exact inversion of the
        // two assertions below.
        let mut state = setup();
        let p1 = add_printed_world(&mut state, CardId(1), PlayerId(0), "Nether Void", 20);
        let (p2, _s) = add_granted_world(
            &mut state,
            CardId(2),
            CardId(3),
            PlayerId(0),
            "Enchanted Realm",
            "World-Granter",
            5,
            30,
        );

        // Prime layers so P2's LAYERED card_types.supertypes contains World when
        // check_world_rule reads membership.
        layers::evaluate_layers(&mut state);
        assert!(
            state.objects[&p2]
                .card_types
                .supertypes
                .contains(&Supertype::World),
            "precondition: P2 must have LAYERED world from the granting static"
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.battlefield.contains(&p2),
            "granted world P2 (acquired world last, T=30) survives — shortest time held"
        );
        assert!(
            !state.battlefield.contains(&p1) && state.players[0].graveyard.contains(&p1),
            "printed world P1 (held since T=20, longer) dies"
        );
    }

    #[test]
    fn sba_world_rule_granted_survivor_follows_source_not_recipient_entry() {
        // NEGATIVE SIBLING (reviewer clarification #3): two GRANTED worlds whose
        // granting SOURCES enter in the OPPOSITE order from the recipients.
        //   A: recipient enters T=100, source enters T=10 → acq = max(100,10)=100.
        //   B: recipient enters T=15,  source enters T=40 → acq = max(15,40)=40.
        // Highest acquisition = A (100) → A survives, B dies. The survivor tracks
        // recipient entry here, but the point is the LOSER (B) is decided by
        // max(recipient, source), NOT naive recipient/source alone:
        //   - naive recipient.timestamp would give A=100, B=15 (same survivor A,
        //     non-discriminating), so we instead assert the acq values directly.
        //   - naive source.timestamp would give A=10, B=40 → survivor B (WRONG),
        //     which the max() combinator flips back to A.
        let mut state = setup();
        let (a, _sa) = add_granted_world(
            &mut state,
            CardId(1),
            CardId(2),
            PlayerId(0),
            "Realm A",
            "Granter A",
            100,
            10,
        );
        let (b, _sb) = add_granted_world(
            &mut state,
            CardId(3),
            CardId(4),
            PlayerId(0),
            "Realm B",
            "Granter B",
            15,
            40,
        );

        layers::evaluate_layers(&mut state);
        // Direct acquisition-time assertions: prove max(recipient, source), which
        // a naive source.timestamp impl (acq(A)=10, acq(B)=40) would invert.
        assert_eq!(
            world_acquisition_timestamp(&state, &state.objects[&a]),
            100,
            "acq(A) = max(recipient 100, source 10) = 100"
        );
        assert_eq!(
            world_acquisition_timestamp(&state, &state.objects[&b]),
            40,
            "acq(B) = max(recipient 15, source 40) = 40"
        );

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.battlefield.contains(&a),
            "A (acq 100, shortest time held) survives"
        );
        assert!(
            !state.battlefield.contains(&b) && state.players[0].graveyard.contains(&b),
            "B (acq 40) dies — a naive source.timestamp impl would wrongly keep B"
        );
    }

    #[test]
    fn sba_world_rule_ignores_phased_out_worlds() {
        // CR 702.26b: a phased-out world is treated as though it doesn't exist —
        // it does not count toward "two or more" and is not moved. With one
        // phased-out world and one active world, the active one is the LONE world
        // and survives untouched.
        //
        // REVERT-FAILING: if the phased-out world were counted, there would be two
        // worlds (T=5 phased-out older, T=20 active newer) → the older phased-out
        // one would be "doomed" and an attempt made to move it; the assertions
        // that it stays put and the graveyard is empty would fail.
        let mut state = setup();
        let phased = add_world(&mut state, CardId(1), PlayerId(0), "The Abyss", 5);
        let active = add_world(&mut state, CardId(2), PlayerId(0), "Nether Void", 20);
        phase_out_object(&mut state, phased);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            state.battlefield.contains(&active),
            "the lone active world survives — the phased-out world doesn't form a pair"
        );
        assert!(
            state.battlefield.contains(&phased),
            "the phased-out world is not moved (treated as nonexistent, CR 702.26b)"
        );
        assert!(
            state.players[0].graveyard.is_empty(),
            "no world is put into the graveyard"
        );
    }

    fn phase_out_object(state: &mut GameState, id: ObjectId) {
        state.objects.get_mut(&id).unwrap().phase_status =
            crate::game::game_object::PhaseStatus::PhasedOut {
                cause: crate::game::game_object::PhaseOutCause::Directly,
            };
    }

    fn zone_changed_for(events: &[GameEvent], id: ObjectId) -> usize {
        events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::ZoneChanged {
                        object_id,
                        ..
                    } if *object_id == id
                )
            })
            .count()
    }

    fn zone_change_records(
        events: &[GameEvent],
    ) -> impl Iterator<Item = &crate::types::game_state::ZoneChangeRecord> {
        events.iter().filter_map(|event| match event {
            GameEvent::ZoneChanged { record, .. } => Some(record.as_ref()),
            _ => None,
        })
    }

    fn add_start_your_engines_permanent(
        state: &mut GameState,
        owner: PlayerId,
        name: &str,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(9100),
            owner,
            name.to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .keywords
            .push(crate::types::keywords::Keyword::StartYourEngines);
        id
    }

    fn add_standalone_augment(state: &mut GameState, owner: PlayerId, name: &str) -> ObjectId {
        let id = create_object(
            state,
            CardId(9200),
            owner,
            name.to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .keywords
            .push(crate::types::keywords::Keyword::Augment);
        id
    }

    #[test]
    fn sba_empty_battlefield_short_circuit_still_runs_nonbattlefield_sbas() {
        crate::game::perf_counters::reset();
        let mut state = setup();
        let token = create_object(
            &mut state,
            CardId(9900),
            PlayerId(0),
            "Graveyard Token".to_string(),
            Zone::Graveyard,
        );
        state.objects.get_mut(&token).unwrap().is_token = true;

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !state.objects.contains_key(&token),
            "empty battlefield short-circuit must still run token cease-to-exist"
        );
        let counters = crate::game::perf_counters::snapshot();
        assert!(counters.sba_battlefield_snapshot_builds > 0);
        assert!(counters.sba_empty_battlefield_short_circuits > 0);
        assert_eq!(
            counters.legend_rule_mode_gate_scans, 0,
            "CR 704.3 + B1: an empty check-start battlefield uses the default empty exemption snapshot without scanning the legend-rule gate"
        );
    }

    #[test]
    fn sba_battlefield_snapshot_rebuilds_once_per_fixpoint_iteration() {
        crate::game::perf_counters::reset();
        let mut state = setup();
        create_creature(&mut state, CardId(9901), PlayerId(0), "Doomed", 1, 0);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        let counters = crate::game::perf_counters::snapshot();
        assert_eq!(
            counters.sba_battlefield_snapshot_builds, 2,
            "one action pass plus one clean pass should build exactly two snapshots"
        );
        assert_eq!(
            counters.legend_rule_mode_gate_scans, 1,
            "capture must scan the legend-rule gate once on the non-empty check and skip capture on the empty second check"
        );
    }

    #[test]
    fn sba_snapshot_stale_id_does_not_emit_zone_or_departure_bookkeeping() {
        let mut state = setup();
        let stale = create_creature(&mut state, CardId(9902), PlayerId(0), "Stale", 1, 0);
        state.objects.get_mut(&stale).unwrap().zone = Zone::Graveyard;
        state.players[0].graveyard.push_back(stale);
        let live = create_creature(&mut state, CardId(9903), PlayerId(0), "Live", 1, 0);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert_eq!(zone_changed_for(&events, stale), 0);
        assert!(!events.iter().any(
            |event| matches!(event, GameEvent::CreatureDestroyed { object_id, .. } if *object_id == stale)
        ));
        assert!(zone_changed_for(&events, live) > 0);
        assert!(
            zone_change_records(&events).all(|record| !record.co_departed.contains(&stale)),
            "stale snapshot IDs must not appear in co-departure bookkeeping"
        );
    }

    #[test]
    fn sba_start_your_engines_late_guard_skips_dead_snapshot_source() {
        let mut state = setup();
        let source = create_creature(&mut state, CardId(9904), PlayerId(0), "Dead Racer", 1, 0);
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .keywords
            .push(crate::types::keywords::Keyword::StartYourEngines);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[0].graveyard.contains(&source));
        assert_eq!(state.players[0].speed, None);
        assert!(!events.iter().any(|event| {
            matches!(
                event,
                GameEvent::SpeedChanged {
                    player: PlayerId(0),
                    ..
                }
            )
        }));
    }

    #[test]
    fn sba_start_your_engines_live_source_sets_speed_one() {
        let mut state = setup();
        add_start_your_engines_permanent(&mut state, PlayerId(0), "Live Racer");

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert_eq!(state.players[0].speed, Some(1));
        assert!(events.iter().any(|event| {
            matches!(
                event,
                GameEvent::SpeedChanged {
                    player: PlayerId(0),
                    old_speed: None,
                    new_speed: Some(1),
                }
            )
        }));
    }

    #[test]
    fn sba_city_blessing_late_guard_ignores_dead_ascend_permanent() {
        let mut state = setup();
        let ascender = add_ascend_permanent(&mut state, PlayerId(0), "Dead Ascender");
        state
            .objects
            .get_mut(&ascender)
            .unwrap()
            .set_toughness(Some(0));
        for i in 0..9 {
            add_filler_permanent(&mut state, PlayerId(0), &format!("Filler{i}"));
        }

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[0].graveyard.contains(&ascender));
        assert!(!state.city_blessing.contains(&PlayerId(0)));
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::CityBlessingGained { .. })));
    }

    #[test]
    fn sba_city_blessing_counts_ten_live_permanents() {
        let mut state = setup();
        add_ascend_permanent(&mut state, PlayerId(0), "Live Ascender");
        for i in 0..9 {
            add_filler_permanent(&mut state, PlayerId(0), &format!("Filler{i}"));
        }

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.city_blessing.contains(&PlayerId(0)));
    }

    #[test]
    fn sba_standalone_augment_phased_out_is_ignored() {
        let mut state = setup();
        let augment = add_standalone_augment(&mut state, PlayerId(0), "Phased Augment");
        phase_out_object(&mut state, augment);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.battlefield.contains(&augment));
        assert!(state.players[0].graveyard.is_empty());
    }

    #[test]
    fn sba_standalone_augment_phased_in_moves_to_graveyard() {
        let mut state = setup();
        let augment = add_standalone_augment(&mut state, PlayerId(0), "Loose Augment");

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[0].graveyard.contains(&augment));
        assert_eq!(zone_changed_for(&events, augment), 1);
    }

    #[test]
    fn sba_standalone_finality_augment_is_exiled_instead() {
        let mut state = setup();
        let augment = add_standalone_augment(&mut state, PlayerId(0), "Finality Augment");
        state
            .objects
            .get_mut(&augment)
            .expect("augment exists")
            .counters_mut(Reader::Outside)
            .insert(CounterType::Finality, 1);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert_eq!(
            state.objects[&augment].zone,
            Zone::Exile,
            "the standalone Augment SBA must use the replacement-aware move path"
        );
        assert!(events.iter().any(|event| {
            matches!(
                event,
                GameEvent::ReplacementApplied {
                    source_id,
                    event_type,
                } if *source_id == augment && event_type == "Moved"
            )
        }));
    }

    #[test]
    fn sba_standalone_augment_dead_before_helper_is_not_processed_twice() {
        let mut state = setup();
        let augment = create_creature(
            &mut state,
            CardId(9905),
            PlayerId(0),
            "Fragile Augment",
            1,
            0,
        );
        state
            .objects
            .get_mut(&augment)
            .unwrap()
            .keywords
            .push(crate::types::keywords::Keyword::Augment);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[0].graveyard.contains(&augment));
        assert_eq!(
            zone_changed_for(&events, augment),
            1,
            "zero-toughness Augment must die once and be skipped by the later Augment helper"
        );
    }

    #[test]
    fn sba_deathtouch_damage_is_lethal() {
        let mut state = setup();
        let creature = create_creature(&mut state, CardId(9906), PlayerId(0), "Touched", 2, 2);
        let obj = state.objects.get_mut(&creature).unwrap();
        obj.set_damage_marked(1);
        obj.dealt_deathtouch_damage = true;

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[0].graveyard.contains(&creature));
        // CR 704.5h: a state-based destruction names no destroying source.
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::CreatureDestroyed { object_id, source_id: None, .. } if *object_id == creature
        )));
    }

    /// CR 704.5g: lethal damage destroys the creature, and the destruction names
    /// no destroying source.
    #[test]
    fn sba_lethal_damage_destruction_has_no_source() {
        let mut state = setup();
        let creature = create_creature(&mut state, CardId(9910), PlayerId(0), "Burned", 2, 2);
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .set_damage_marked(2);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert!(state.players[0].graveyard.contains(&creature));
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::CreatureDestroyed { object_id, source_id: None, .. } if *object_id == creature
        )));
    }

    #[test]
    fn sba_lethal_damage_ignores_nonpositive_toughness_candidates() {
        let mut state = setup();
        let zero = create_creature(&mut state, CardId(9907), PlayerId(0), "Zero Touched", 2, 0);
        let negative = create_creature(
            &mut state,
            CardId(9908),
            PlayerId(0),
            "Negative Touched",
            2,
            -1,
        );
        for creature in [zero, negative] {
            let obj = state.objects.get_mut(&creature).unwrap();
            obj.set_damage_marked(1);
            obj.dealt_deathtouch_damage = true;
        }

        let mut events = Vec::new();
        let mut any_performed = false;
        let battlefield_snapshot = state.battlefield_phased_in_ids();
        check_lethal_damage(
            &mut state,
            &mut events,
            &mut any_performed,
            &battlefield_snapshot,
        );

        assert!(
            !any_performed,
            "CR 704.5g and CR 704.5h both require toughness greater than 0; \
             nonpositive toughness belongs to the zero-toughness SBA"
        );
        assert!(state.battlefield.contains(&zero));
        assert!(state.battlefield.contains(&negative));
        assert!(!events.iter().any(
            |event| matches!(event, GameEvent::CreatureDestroyed { object_id, .. } if *object_id == zero || *object_id == negative)
        ));
    }

    #[test]
    fn sba_stale_zero_toughness_deathtouch_candidate_is_not_processed() {
        let mut state = setup();
        let stale = create_creature(&mut state, CardId(9909), PlayerId(0), "Stale Touched", 2, 0);
        {
            let obj = state.objects.get_mut(&stale).unwrap();
            obj.zone = Zone::Graveyard;
            obj.set_damage_marked(1);
            obj.dealt_deathtouch_damage = true;
        }
        state.players[0].graveyard.push_back(stale);
        let live = create_creature(&mut state, CardId(9910), PlayerId(0), "Live Doomed", 1, 0);

        let mut events = Vec::new();
        check_state_based_actions(&mut state, &mut events);

        assert_eq!(zone_changed_for(&events, stale), 0);
        assert!(!events.iter().any(
            |event| matches!(event, GameEvent::CreatureDestroyed { object_id, .. } if *object_id == stale)
        ));
        assert!(state.players[0].graveyard.contains(&live));
    }

    /// Phase B discriminating test for the SBA lethal-damage-destruction loop
    /// (`check_lethal_damage`, sba.rs ~:531). Before Phase B the inner ZoneChange
    /// was delivered with a bare `zones::move_to_zone`, so a lethal-damage death
    /// redirected to the battlefield (CR 614.6) dropped the CR 614.1c
    /// `EntersWithAdditionalCounters` static (Kalain class). Routing the inner
    /// delivery through `zone_pipeline::deliver` restores the full delivery tail.
    ///
    /// Drives the real lethal-damage SBA (`check_lethal_damage` ->
    /// `replace_event` -> `deliver`) for a single check and asserts the
    /// re-entered creature receives the additional +1/+1 counter. The private
    /// `check_lethal_damage` is driven directly (rather than the repeating
    /// `check_state_based_actions`) so exactly one redirected entry is delivered
    /// — repeated SBA passes would re-deliver the entry and stack the counter,
    /// obscuring the discriminating signal. FAILS on the old raw move (0
    /// counters), passes through the tail (exactly 1).
    #[test]
    fn sba_lethal_damage_redirected_to_battlefield_applies_enters_with_counters_tail() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, ControllerRef, Effect, FilterProp,
            ReplacementDefinition, StaticDefinition, TypedFilter,
        };
        use crate::types::replacements::ReplacementEvent;
        use std::sync::Arc;

        let mut state = setup();
        // A 2/2 with lethal damage marked and a "would die -> return to the
        // battlefield" self-redirect.
        let victim = create_creature(&mut state, CardId(1), PlayerId(0), "Resilient Bear", 2, 2);
        {
            let obj = state.objects.get_mut(&victim).unwrap();
            obj.set_damage_marked(2); // CR 704.5g: lethal damage.
            let def = ReplacementDefinition::new(ReplacementEvent::Moved)
                .destination_zone(Zone::Graveyard)
                .valid_card(TargetFilter::SelfRef)
                .execute(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::ChangeZone {
                        actor: crate::types::ability::LibraryInstructionActor::Controller,
                        library_shuffle: Default::default(),
                        destination: Zone::Battlefield,
                        origin: None,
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
                ))
                .description("Return to the battlefield instead of dying".to_string());
            obj.replacement_definitions.push(def.clone());
            Arc::make_mut(&mut obj.base_replacement_definitions).push(def);
        }

        // CR 614.1c: a separate P0 enchantment grants "other creatures you
        // control enter with an additional +1/+1 counter".
        let lord = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Counter Lord".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&lord).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            let def = StaticDefinition::new(StaticMode::EntersWithAdditionalCounters {
                counter_type: CounterType::Plus1Plus1,
                count: 1,
            })
            .affected(TargetFilter::Typed(
                TypedFilter::creature()
                    .controller(ControllerRef::You)
                    .properties(vec![FilterProp::Another]),
            ));
            obj.static_definitions.push(def.clone());
            Arc::make_mut(&mut obj.base_static_definitions).push(def);
        }

        let mut events = Vec::new();
        let mut any_performed = false;
        let battlefield_snapshot = state.battlefield_phased_in_ids();
        check_lethal_damage(
            &mut state,
            &mut events,
            &mut any_performed,
            &battlefield_snapshot,
        );

        assert!(
            any_performed,
            "the lethal-damage SBA must have acted on the creature"
        );
        assert_eq!(
            state.objects[&victim].zone,
            Zone::Battlefield,
            "the Moved redirect returns the lethally-damaged creature to the battlefield"
        );
        assert_eq!(
            state.objects[&victim]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(1),
            "a lethal-damage death redirected to the battlefield must receive the CR 614.1c \
             enters-with-additional-counter via the full delivery tail"
        );
    }
}

#[cfg(test)]
mod designation_walk_tests {
    use super::*;
    use crate::game::scenario::GameScenario;
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::mana::{ManaType, ManaUnit};
    use crate::types::phase::Phase;

    const P0: PlayerId = PlayerId(0);
    const P1: PlayerId = PlayerId(1);

    /// P1: Twilight Prophet (Ascend), Bifur, Melodic Rider (Storied, legendary) and Howlsquad
    /// Heavy (Start your engines!), Prophet entering first. P0: Sol Ring, Ornithopter, Darksteel
    /// Relic and `p0_plains` Plains, none with a designation keyword.
    fn attribution_board(
        p0_plains: usize,
        extra: impl FnOnce(&mut GameScenario),
    ) -> (GameState, ObjectId) {
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let prophet = scenario.add_real_card(P1, "Twilight Prophet", Zone::Battlefield, db);
        for name in ["Bifur, Melodic Rider", "Howlsquad Heavy"] {
            scenario.add_real_card(P1, name, Zone::Battlefield, db);
        }
        for name in ["Sol Ring", "Ornithopter", "Darksteel Relic"] {
            scenario.add_real_card(P0, name, Zone::Battlefield, db);
        }
        for _ in 0..p0_plains {
            scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
        }
        extra(&mut scenario);
        (scenario.build().state().clone(), prophet)
    }

    /// The attribution board with seven more Plains for P1.
    fn ten_permanent_board() -> GameState {
        let db = crate::test_support::shared_card_db();
        attribution_board(7, |scenario| {
            for _ in 0..7 {
                scenario.add_real_card(P1, "Plains", Zone::Battlefield, db);
            }
        })
        .0
    }

    /// The attribution board with two more historic permanents for P1.
    fn three_historic_board() -> GameState {
        let db = crate::test_support::shared_card_db();
        attribution_board(7, |scenario| {
            for name in ["Sol Ring", "Ornithopter"] {
                scenario.add_real_card(P1, name, Zone::Battlefield, db);
            }
        })
        .0
    }

    /// The attribution board with six Plains for P0, after P0's Act of Treason resolves on P1's
    /// Twilight Prophet.
    fn stolen_prophet_board() -> (GameState, ObjectId) {
        let db = crate::test_support::shared_card_db();
        let mut act = ObjectId(0);
        let (state, prophet) = attribution_board(6, |scenario| {
            act = scenario.add_real_card(P0, "Act of Treason", Zone::Hand, db);
            scenario.with_mana_pool(
                P0,
                [ManaType::Red, ManaType::Colorless, ManaType::Colorless]
                    .into_iter()
                    .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
                    .collect(),
            );
        });
        let mut runner = crate::game::scenario::GameRunner::from_state(state);
        runner.cast(act).target_object(prophet).resolve();
        (runner.state().clone(), prophet)
    }

    fn checked(mut state: GameState) -> GameState {
        check_state_based_actions(&mut state, &mut Vec::new());
        state
    }

    fn speeds(state: &GameState) -> Vec<Option<u8>> {
        state.players.iter().map(|player| player.speed).collect()
    }

    /// CR 110.2 + CR 702.179a + CR 702.131b + CR 702.195a: each player's designations come from
    /// the permanents that player controls: P1's Howlsquad Heavy starts P1's speed, and neither
    /// P1's three permanents nor P0's ten, which carry no keyword, grant a blessing or a story.
    #[test]
    fn each_designation_reads_its_controllers_permanents() {
        let state = checked(attribution_board(7, |_| {}).0);
        assert_eq!(speeds(&state), vec![None, Some(1)]);
        assert!(state.city_blessing.is_empty());
        assert!(state.enduring_story.is_empty());
    }

    /// The attribution board's reach: seven more Plains give P1 the blessing (CR 702.131b), two
    /// more historic permanents give P1 the story (CR 702.195a, CR 700.6), and a speed of 2 stays
    /// 2 (CR 702.179a).
    #[test]
    fn the_attribution_board_grants_each_designation_one_change_away() {
        let state = checked(ten_permanent_board());
        assert_eq!(state.city_blessing, HashSet::from([P1]));
        assert!(state.enduring_story.is_empty());

        let state = checked(three_historic_board());
        assert_eq!(*state.enduring_story, HashSet::from([P1]));
        assert!(state.city_blessing.is_empty());

        let (mut state, _) = attribution_board(7, |_| {});
        state.players[1].speed = Some(2);
        assert_eq!(speeds(&checked(state)), vec![None, Some(2)]);
    }

    /// CR 110.2: P0's Act of Treason ("Gain control of target creature until end of turn.") on
    /// P1's Twilight Prophet makes ten permanents P0 controls, one with Ascend: P0 gets the city's
    /// blessing and P1, its owner, does not (CR 702.131b).
    #[test]
    fn a_stolen_ascend_permanent_blesses_its_controller() {
        let (state, prophet) = stolen_prophet_board();
        assert_eq!(state.objects[&prophet].controller, P0, "reach: the theft");
        assert_eq!(state.city_blessing, HashSet::from([P0]));
    }

    /// The per-player walk the one walk replaces, kept as the reference.
    fn per_player_status(state: &GameState, player: PlayerId) -> DesignationStatus {
        use crate::types::keywords::Keyword;
        let mut status = DesignationStatus::default();
        for obj in state
            .battlefield_phased_in_ids()
            .iter()
            .filter_map(|id| live_battlefield_object(state, id))
            .filter(|obj| obj.controller == player)
        {
            status.permanents += 1;
            status.ascend = status.ascend || obj.has_keyword(&Keyword::Ascend);
            status.storied = status.storied || obj.has_keyword(&Keyword::Storied);
            status.start_your_engines =
                status.start_your_engines || obj.has_keyword(&Keyword::StartYourEngines);
        }
        status
    }

    /// CR 110.2: on the mill dump and on each board above, every player's status from the one
    /// walk equals the per-player walk's.
    #[test]
    fn the_one_walk_equals_the_per_player_walk() {
        let attribution = attribution_board(7, |_| {}).0;
        assert!(
            per_player_status(&attribution, P1).ascend,
            "reach: Prophet, entered first, gives P1 Ascend"
        );
        for state in [
            crate::types::game_state::lazy_sample_and_shared_fence_tests::mill_dump(),
            attribution,
            ten_permanent_board(),
            three_historic_board(),
            stolen_prophet_board().0,
        ] {
            let statuses = designation_statuses(&state, &state.battlefield_phased_in_ids());
            for player in &state.players {
                assert_eq!(
                    designation_status(&statuses, player.id),
                    per_player_status(&state, player.id),
                    "{:?}",
                    player.id
                );
            }
        }
    }

    /// CR 702.179a + CR 702.131b + CR 702.195a: when every player has a speed, the city's
    /// blessing and an enduring story, all kept for the rest of the game, the check walks no
    /// permanent; the same board without them is walked.
    #[test]
    fn holding_every_designation_skips_the_walk() {
        let walks = |state: &mut GameState| {
            DESIGNATION_WALKS.with(|walks| walks.set(0));
            check_state_based_actions(state, &mut Vec::new());
            DESIGNATION_WALKS.with(std::cell::Cell::get)
        };
        let (mut state, _) = attribution_board(7, |_| {});
        assert!(walks(&mut state.clone()) > 0, "reach: the board is walked");
        for player in [P0, P1] {
            state.players[player.0 as usize].speed = Some(1);
            state.city_blessing.insert(player);
            state.enduring_story.insert(player);
        }
        assert_eq!(walks(&mut state), 0);
        assert_eq!(speeds(&state), vec![Some(1), Some(1)]);
        assert_eq!(state.city_blessing.len(), 2);
        assert_eq!(state.enduring_story.len(), 2);
    }
}

#[cfg(all(test, feature = "test-support"))]
mod pt_report_arithmetic_tests {
    use crate::game::object_reads::Reader;
    #[test]
    fn sba_deathtouch_record_clear_preserves_sharing() {
        use crate::game::{
            scenario::{GameScenario, P0},
            scenario_db::GameScenarioDbExt,
        };
        use crate::types::zones::Zone;
        // Darksteel Myr: "Indestructible (Damage and effects that say \"destroy\" don't destroy this creature. If its toughness is 0 or less, it still dies.)"
        // Grizzly Bears is textless. The deathtouch-damage record is staged by hand on the Myr (no deathtouch
        // source is on the board), which isolates the SBA checkpoint; the assertions read the post-SBA state.
        let db = crate::database::card_db::CardDatabase::from_integration_fixture().unwrap();
        let mut scenario = GameScenario::new();
        let myr = scenario.add_real_card(P0, "Darksteel Myr", Zone::Battlefield, &db);
        let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db);
        let mut state = scenario.build().state().clone();
        crate::game::layers::flush_layers(&mut state);
        let mut events = Vec::new();
        let false_records = state.clone();
        super::check_state_based_actions(&mut state, &mut events);
        assert!(state.objects.ptr_eq(&false_records.objects));
        assert!(state
            .objects
            .unshared_ids(&false_records.objects)
            .is_empty());
        assert!(state
            .objects
            .shares_object_with(&false_records.objects, myr));
        assert!(state
            .objects
            .shares_object_with(&false_records.objects, bear));

        let object = state.objects.get_mut(&myr).unwrap();
        object.set_damage_marked(1);
        object.dealt_deathtouch_damage = true;
        let true_record = state.clone();
        // CR 702.12b: indestructibility excludes Myr from destruction despite the damage record.
        assert!(
            super::lethal_damage_candidates(&state, &state.battlefield_phased_in_ids()).is_empty()
        );
        assert!(true_record.objects[&myr].dealt_deathtouch_damage);
        // CR 704.5h: the next check consumes damage-since-last-check, even when Myr survives.
        super::check_state_based_actions(&mut state, &mut events);
        assert!(!state.objects[&myr].dealt_deathtouch_damage);
        assert_eq!(state.objects[&myr].zone, Zone::Battlefield);
        assert_eq!(state.objects[&myr].damage_marked(Reader::Outside), 1);
        assert_eq!(
            state.objects.unshared_ids(&true_record.objects),
            std::collections::BTreeSet::from([myr])
        );
        assert!(!state.objects.shares_object_with(&true_record.objects, myr));
        assert!(state.objects.shares_object_with(&true_record.objects, bear));
        let consumed = state.clone();
        super::check_state_based_actions(&mut state, &mut events);
        assert!(state.objects.ptr_eq(&consumed.objects));
    }

    #[test]
    fn power_toughness_layer_reports_widen_before_subtracting() {
        use crate::game::{
            scenario::{GameScenario, P0},
            scenario_db::GameScenarioDbExt,
        };
        use crate::types::zones::Zone;
        // Grizzly Bears is textless. Extreme cached power/base readings test representation,
        // not a claim that its printed characteristics contain these numbers.
        let db = crate::database::card_db::CardDatabase::from_integration_fixture().unwrap();
        for (old, new) in [
            (-1, i32::MAX),
            (i32::MAX, -2),
            (i32::MIN, i32::MAX),
            (i32::MAX, i32::MIN),
            (i32::MAX, -1),
        ] {
            let mut s = GameScenario::new();
            let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db);
            let mut state = s.build().state().clone();
            crate::game::layers::flush_layers(&mut state);
            let object = state.objects.get_mut(&bear).unwrap();
            object.set_power(Some(old));
            object.set_copiable_base_power(Some(new));
            state.layers_dirty.mark_full();
            let mut events = Vec::new();
            super::check_state_based_actions(&mut state, &mut events);
            let report = events
                .iter()
                .map(|event| serde_json::to_value(event).unwrap())
                .find(|event| event["type"] == "PowerToughnessChanged")
                .expect("the real layer producer reports its change");
            let delta = i64::from(new) - i64::from(old);
            assert_eq!(report["data"]["power"], new);
            assert_eq!(report["data"]["power_delta"], delta);
            assert_eq!(report["data"]["toughness_delta"], 0);
            assert_eq!(report["data"]["toughness"], 2);
            assert_eq!(state.objects[&bear].power(Reader::Outside), Some(new));
            assert_eq!(state.objects[&bear].toughness(Reader::Outside), Some(2));
            assert_eq!(state.objects[&bear].zone, Zone::Battlefield);
        }
    }
}
